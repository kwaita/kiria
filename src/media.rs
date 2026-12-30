//! Image / SVG / audio tabs.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use eframe::egui::{self, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke};
use egui_material3::{material_symbol::material_symbol_text, ColorRole};
use rodio::Source;

use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaKind {
    Image,
    Audio,
}

pub fn kind_of(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_string_lossy().to_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" => Some(MediaKind::Image),
        "mp3" | "wav" | "ogg" | "oga" | "flac" | "m4a" | "aac" | "opus" | "mp4a" => Some(MediaKind::Audio),
        _ => None,
    }
}

// ------------------------------------------------------------------- audio

pub struct AudioPlayer {
    path: PathBuf,
    // Dropping the stream silences the sink, so both live together.
    _stream: Option<rodio::OutputStream>,
    sink: Option<rodio::Sink>,
    pub error: Option<String>,
    pub duration: Option<Duration>,
    pub peaks: Vec<f32>,
    rx: Option<Receiver<(Vec<f32>, Option<Duration>)>>,
    pub volume: f32,
    loaded: bool,
    started: bool,
}

impl AudioPlayer {
    pub fn new(path: &Path, volume: f32) -> Self {
        let (tx, rx) = channel();
        let p = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(analyse(&p));
        });
        let mut me = Self {
            path: path.to_path_buf(),
            _stream: None,
            sink: None,
            error: None,
            duration: None,
            peaks: Vec::new(),
            rx: Some(rx),
            volume,
            loaded: false,
            started: false,
        };
        me.open_device();
        me
    }

    fn open_device(&mut self) {
        match rodio::OutputStreamBuilder::open_default_stream() {
            Ok(mut stream) => {
                stream.log_on_drop(false);
                let sink = rodio::Sink::connect_new(stream.mixer());
                sink.set_volume(self.volume);
                sink.pause();
                self._stream = Some(stream);
                self.sink = Some(sink);
                self.load();
            }
            Err(e) => self.error = Some(format!("No audio output available: {e}")),
        }
    }

    fn load(&mut self) {
        let Some(sink) = &self.sink else { return };
        match File::open(&self.path).map_err(|e| e.to_string()).and_then(|f| rodio::Decoder::try_from(f).map_err(|e| e.to_string())) {
            Ok(src) => {
                if self.duration.is_none() {
                    self.duration = src.total_duration();
                }
                sink.append(src);
                self.loaded = true;
            }
            Err(e) => self.error = Some(format!("Cannot decode this file: {e}")),
        }
    }

    /// Collects the waveform once the background analysis finishes.
    pub fn poll(&mut self) {
        if let Some(rx) = &self.rx {
            if let Ok((peaks, dur)) = rx.try_recv() {
                self.peaks = peaks;
                if self.duration.is_none() {
                    self.duration = dur;
                }
                self.rx = None;
            }
        }
    }

    pub fn analysing(&self) -> bool {
        self.rx.is_some()
    }

    pub fn is_playing(&self) -> bool {
        self.sink.as_ref().is_some_and(|s| !s.is_paused() && !s.empty())
    }

    pub fn position(&self) -> Duration {
        self.sink.as_ref().map(|s| s.get_pos()).unwrap_or_default()
    }

    /// The track played to its end (not merely paused).
    pub fn finished(&self) -> bool {
        self.started && self.sink.as_ref().is_some_and(|s| s.empty())
    }

    pub fn toggle(&mut self) {
        self.started = true;
        let Some(sink) = &self.sink else { return };
        if sink.empty() {
            // Finished: start over.
            self.load();
        }
        let Some(sink) = &self.sink else { return };
        if sink.is_paused() || sink.empty() {
            sink.play();
        } else {
            sink.pause();
        }
    }

    pub fn stop(&mut self) {
        if let Some(s) = &self.sink {
            s.pause();
        }
    }

    pub fn seek(&mut self, to: Duration) {
        if self.sink.as_ref().is_some_and(|s| s.empty()) {
            self.load();
        }
        if let Some(s) = &self.sink {
            let _ = s.try_seek(to);
        }
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = v;
        if let Some(s) = &self.sink {
            s.set_volume(v);
        }
    }
}

/// Decodes the whole file once for the waveform (and the length, if unknown).
fn analyse(path: &Path) -> (Vec<f32>, Option<Duration>) {
    let Ok(f) = File::open(path) else { return (Vec::new(), None) };
    let Ok(src) = rodio::Decoder::try_from(f) else { return (Vec::new(), None) };
    let ch = src.channels() as usize;
    let rate = src.sample_rate() as f64;
    let chunk = 1024 * ch.max(1);
    let mut peaks = Vec::new();
    let (mut max, mut n, mut total) = (0f32, 0usize, 0u64);
    for s in src {
        max = max.max(s.abs());
        n += 1;
        total += 1;
        if n == chunk {
            peaks.push(max);
            max = 0.0;
            n = 0;
        }
    }
    if n > 0 {
        peaks.push(max);
    }
    let dur = (rate > 0.0 && ch > 0).then(|| Duration::from_secs_f64(total as f64 / ch as f64 / rate));
    // Rebin to at most 600 bars.
    const BARS: usize = 600;
    if peaks.len() > BARS {
        let per = peaks.len() as f32 / BARS as f32;
        peaks = (0..BARS)
            .map(|i| {
                let a = (i as f32 * per) as usize;
                let b = (((i + 1) as f32 * per) as usize).min(peaks.len()).max(a + 1);
                peaks[a..b].iter().cloned().fold(0.0, f32::max)
            })
            .collect();
    }
    let top = peaks.iter().cloned().fold(0.0, f32::max).max(0.001);
    for p in &mut peaks {
        *p /= top;
    }
    (peaks, dur)
}

fn clock(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

// ------------------------------------------------------------------- tab

/// A decoded picture and its original size.
type Decoded = Result<(egui::ColorImage, (u32, u32)), String>;

enum Raster {
    Idle,
    Loading(Receiver<Decoded>),
    Ready(egui::TextureHandle),
    Failed(String),
}

pub struct Media {
    pub id: u64,
    pub path: PathBuf,
    pub kind: MediaKind,
    /// `None`: fit the window.
    zoom: Option<f32>,
    size: Option<(f32, f32)>,
    bytes: u64,
    audio: Option<AudioPlayer>,
    raster: Raster,
}

impl Media {
    pub fn new(id: u64, path: &Path, volume: f32, autoplay: bool) -> Self {
        let kind = kind_of(path).unwrap_or(MediaKind::Image);
        let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let size = if kind == MediaKind::Image { image_size(path) } else { None };
        let mut audio = (kind == MediaKind::Audio).then(|| AudioPlayer::new(path, volume));
        if autoplay {
            if let Some(a) = &mut audio {
                a.toggle();
            }
        }
        Self { id, path: path.to_path_buf(), kind, zoom: None, size, bytes, audio, raster: Raster::Idle }
    }

    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn stop(&mut self) {
        if let Some(a) = &mut self.audio {
            a.stop();
        }
    }
}

fn is_svg(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

/// Decodes a raster image (format sniffed from the content, not the extension).
fn decode(path: &Path) -> Result<(egui::ColorImage, (u32, u32)), String> {
    let mut img = image::open(path).map_err(|e| e.to_string())?;
    let dims = (img.width(), img.height());
    const MAX: u32 = 8192;
    if img.width() > MAX || img.height() > MAX {
        img = img.resize(MAX, MAX, image::imageops::FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok((egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), dims))
}

fn image_size(path: &Path) -> Option<(f32, f32)> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
        return svg_size(&std::fs::read_to_string(path).ok()?);
    }
    image::image_dimensions(path).ok().map(|(w, h)| (w as f32, h as f32))
}

fn svg_size(s: &str) -> Option<(f32, f32)> {
    let tag = &s[s.find("<svg")?..];
    let tag = &tag[..tag.find('>')?];
    let attr = |name: &str| -> Option<String> {
        let i = tag.find(&format!("{name}=\""))? + name.len() + 2;
        Some(tag[i..i + tag[i..].find('"')?].to_string())
    };
    let num = |v: String| v.trim_end_matches(|c: char| c.is_alphabetic() || c == '%').trim().parse::<f32>().ok();
    if let (Some(w), Some(h)) = (attr(" width").and_then(num), attr(" height").and_then(num)) {
        return Some((w, h));
    }
    let vb: Vec<f32> = attr("viewBox")?.split([' ', ',']).filter_map(|x| x.parse().ok()).collect();
    (vb.len() == 4).then(|| (vb[2], vb[3]))
}

fn file_uri(p: &Path) -> String {
    format!("file://{}", p.display()).replace('\\', "/")
}

fn human(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1048576.0 {
        format!("{:.1} MB", b / 1048576.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// The audio files in the same folder, sorted by name.
fn audio_siblings(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else { return Vec::new() };
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| kind_of(p) == Some(MediaKind::Audio)).collect())
        .unwrap_or_default();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    v
}

fn neighbour(path: &Path, step: i32) -> Option<PathBuf> {
    let all = audio_siblings(path);
    let i = all.iter().position(|p| p == path)? as i32;
    let j = i + step;
    (0..all.len() as i32).contains(&j).then(|| all[j as usize].clone())
}

impl Media {
    /// Loads another audio file into this tab (previous / next track).
    fn switch_to(&mut self, path: &Path, volume: f32) {
        let mut next = Media::new(self.id, path, volume, true);
        std::mem::swap(self, &mut next);
        next.stop();
    }
}

pub fn show(ui: &mut egui::Ui, m: &mut Media, volume: &mut f32) {
    let ctx = ui.ctx().clone();
    let c = |r| theme::color(&ctx, r);
    ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, c(ColorRole::SurfaceContainerLowest));
    match m.kind {
        MediaKind::Image => show_image(ui, m),
        MediaKind::Audio => {
            if let Some(next) = show_audio(ui, m, volume) {
                m.switch_to(&next, *volume);
            }
        }
    }
}

fn toolbar_button(ui: &mut egui::Ui, icon: &str, tip: &str) -> bool {
    let ctx = ui.ctx().clone();
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 30.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 15.0, theme::color(&ctx, ColorRole::OnSurface).gamma_multiply(0.12));
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        material_symbol_text(icon),
        FontId::proportional(20.0),
        theme::color(&ctx, ColorRole::OnSurfaceVariant),
    );
    resp.on_hover_text(tip).clicked()
}

fn show_image(ui: &mut egui::Ui, m: &mut Media) {
    let ctx = ui.ctx().clone();
    let muted = theme::color(&ctx, ColorRole::OnSurfaceVariant);
    let svg = is_svg(&m.path);
    if !svg {
        if matches!(m.raster, Raster::Idle) {
            let (tx, rx) = channel();
            let p = m.path.clone();
            let c2 = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(decode(&p));
                c2.request_repaint();
            });
            m.raster = Raster::Loading(rx);
        }
        if let Raster::Loading(rx) = &m.raster {
            match rx.try_recv() {
                Ok(Ok((img, dims))) => {
                    m.size = Some((dims.0 as f32, dims.1 as f32));
                    let tex = ctx.load_texture(format!("kiria-img-{}", m.id), img, egui::TextureOptions::LINEAR);
                    m.raster = Raster::Ready(tex);
                }
                Ok(Err(e)) => m.raster = Raster::Failed(e),
                Err(_) => {}
            }
        }
        if let Raster::Failed(e) = &m.raster {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(material_symbol_text("broken_image")).size(48.0).color(muted));
                ui.add_space(6.0);
                ui.label(RichText::new("This image can't be displayed").size(16.0).strong());
                ui.add_space(4.0);
                ui.label(RichText::new(e.as_str()).size(12.5).color(Color32::from_rgb(0xE5, 0x39, 0x35)));
                ui.label(RichText::new(m.path.display().to_string()).size(11.5).color(muted));
            });
            return;
        }
    }
    let native = m.size.unwrap_or((512.0, 512.0));
    let avail_for_fit = ui.available_size() - vec2(0.0, 44.0);
    let fit = ((avail_for_fit.x - 24.0) / native.0).min((avail_for_fit.y - 24.0) / native.1).clamp(0.01, 1.0);
    let scale = m.zoom.unwrap_or(fit);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        if toolbar_button(ui, "fit_screen", "Fit to window") {
            m.zoom = None;
        }
        if toolbar_button(ui, "image", "Actual size (100%)") {
            m.zoom = Some(1.0);
        }
        if toolbar_button(ui, "zoom_out", "Zoom out") {
            m.zoom = Some((scale / 1.25).max(0.02));
        }
        if toolbar_button(ui, "zoom_in", "Zoom in") {
            m.zoom = Some((scale * 1.25).min(32.0));
        }
        let ext = m.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default();
        let dims = m.size.map(|(w, h)| format!("{w:.0} × {h:.0}  ·  ")).unwrap_or_default();
        ui.add(
            egui::Label::new(RichText::new(format!("{dims}{ext}  ·  {}  ·  {:.0}%", human(m.bytes), scale * 100.0)).color(muted).size(12.5))
                .truncate(),
        );
    });
    let hovered = ui.rect_contains_pointer(ui.available_rect_before_wrap());
    if hovered {
        let z = ui.input(|i| i.zoom_delta());
        if (z - 1.0).abs() > 0.001 {
            m.zoom = Some((scale * z).clamp(0.02, 32.0));
        }
    }
    let size = vec2(native.0 * scale, native.1 * scale);
    let uri = file_uri(&m.path);
    egui::ScrollArea::both().id_salt(("kiria_img", m.id)).auto_shrink([false, false]).show(ui, |ui| {
        let avail = vec2(ui.available_width().min(ui.clip_rect().width()), ui.available_height().min(ui.clip_rect().height()));
        let (outer, _) = ui.allocate_exact_size(vec2(size.x.max(avail.x), size.y.max(avail.y)), Sense::drag());
        let rect = Rect::from_center_size(outer.center(), size);
        // Checkerboard so transparent areas are visible.
        let visible = rect.intersect(ui.clip_rect());
        if visible.is_positive() {
            let tile = 12.0;
            let (a, b) = (Color32::from_gray(0x44), Color32::from_gray(0x55));
            let x0 = ((visible.left() - rect.left()) / tile).floor() as i32;
            let y0 = ((visible.top() - rect.top()) / tile).floor() as i32;
            let x1 = ((visible.right() - rect.left()) / tile).ceil() as i32;
            let y1 = ((visible.bottom() - rect.top()) / tile).ceil() as i32;
            ui.painter().rect_filled(visible, 0.0, a);
            for yi in y0..y1 {
                for xi in x0..x1 {
                    if (xi + yi) % 2 == 0 {
                        continue;
                    }
                    let t = Rect::from_min_size(rect.min + vec2(xi as f32 * tile, yi as f32 * tile), vec2(tile, tile));
                    ui.painter().rect_filled(t.intersect(visible), 0.0, b);
                }
            }
        }
        match &m.raster {
            Raster::Ready(tex) if !svg => {
                let st = egui::load::SizedTexture::new(tex.id(), tex.resolution_vec2());
                ui.put(rect, egui::Image::new(st).fit_to_exact_size(size));
            }
            Raster::Loading(_) => {
                ui.put(rect, egui::Spinner::new());
            }
            _ => {
                ui.put(rect, egui::Image::new(uri).fit_to_exact_size(size));
            }
        }
    });
}

fn show_audio(ui: &mut egui::Ui, m: &mut Media, volume: &mut f32) -> Option<PathBuf> {
    let ctx = ui.ctx().clone();
    let c = |r| theme::color(&ctx, r);
    let name = m.name();
    let prev = neighbour(&m.path, -1);
    let next = neighbour(&m.path, 1);
    let mut go: Option<PathBuf> = None;
    let meta = format!("{}  ·  {}", m.path.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_default(), human(m.bytes));
    let Some(a) = &mut m.audio else { return None };
    a.poll();
    if a.is_playing() || a.analysing() {
        ctx.request_repaint_after(Duration::from_millis(60));
    }
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(material_symbol_text("music_note")).size(56.0).color(c(ColorRole::Primary)));
        ui.add_space(6.0);
        ui.label(RichText::new(&name).size(20.0).strong());
        ui.label(RichText::new(meta).size(12.5).color(c(ColorRole::OnSurfaceVariant)));
    });
    ui.add_space(24.0);

    let width = (ui.available_width() - 80.0).clamp(240.0, 900.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 120.0), Sense::click_and_drag());
    let rect = Rect::from_center_size(egui::pos2(ui.max_rect().center().x, rect.center().y), rect.size());
    let dur = a.duration.unwrap_or_default();
    let pos = a.position();
    let frac = if dur.as_secs_f32() > 0.0 { (pos.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0) } else { 0.0 };
    ui.painter().rect_filled(rect, 12.0, c(ColorRole::SurfaceContainer));
    let inner = rect.shrink2(vec2(12.0, 14.0));
    if a.peaks.is_empty() {
        let msg = if a.analysing() { "Reading waveform…" } else { "No waveform available" };
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(13.0), c(ColorRole::OnSurfaceVariant));
    } else {
        let n = a.peaks.len();
        let bw = inner.width() / n as f32;
        for (i, p) in a.peaks.iter().enumerate() {
            let x = inner.left() + (i as f32 + 0.5) * bw;
            let h = (p * inner.height()).max(2.0);
            let col = if (i as f32 / n as f32) <= frac { c(ColorRole::Primary) } else { c(ColorRole::OutlineVariant) };
            ui.painter().line_segment(
                [egui::pos2(x, inner.center().y - h / 2.0), egui::pos2(x, inner.center().y + h / 2.0)],
                Stroke::new((bw * 0.7).clamp(1.0, 4.0), col),
            );
        }
        let px = inner.left() + inner.width() * frac;
        ui.painter().line_segment([egui::pos2(px, rect.top() + 6.0), egui::pos2(px, rect.bottom() - 6.0)], Stroke::new(2.0, c(ColorRole::OnSurface)));
    }
    if (resp.clicked() || resp.dragged()) && dur.as_secs_f32() > 0.0 {
        if let Some(p) = resp.interact_pointer_pos() {
            let f = ((p.x - inner.left()) / inner.width()).clamp(0.0, 1.0);
            a.seek(Duration::from_secs_f32(dur.as_secs_f32() * f));
        }
    }

    ui.add_space(14.0);
    let mut new_volume = None;
    ui.vertical_centered(|ui| {
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - 420.0) / 2.0).max(0.0));
            let icon = if a.is_playing() { "pause" } else { "play_arrow" };
            if prev.is_some() && toolbar_button(ui, "skip_previous", "Previous track") {
                go = prev.clone();
            }
            if toolbar_button(ui, "replay_10", "Back 10 seconds") {
                a.seek(pos.saturating_sub(Duration::from_secs(10)));
            }
            let (r, rr) = ui.allocate_exact_size(vec2(52.0, 52.0), Sense::click());
            ui.painter().circle_filled(r.center(), 26.0, if rr.hovered() { c(ColorRole::Primary) } else { c(ColorRole::Primary).gamma_multiply(0.9) });
            ui.painter().text(r.center(), Align2::CENTER_CENTER, material_symbol_text(icon), FontId::proportional(30.0), c(ColorRole::OnPrimary));
            if rr.on_hover_text("Play / pause").clicked() {
                a.toggle();
            }
            if next.is_some() && toolbar_button(ui, "skip_next", "Next track") {
                go = next.clone();
            }
            ui.label(RichText::new(format!("{} / {}", clock(pos), if dur.is_zero() { "--:--".into() } else { clock(dur) })).monospace().size(13.0));
            ui.add_space(10.0);
            ui.label(RichText::new(material_symbol_text(if *volume <= 0.001 { "volume_off" } else { "volume_up" })).size(18.0).color(c(ColorRole::OnSurfaceVariant)));
            let mut v = *volume;
            if ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(false)).changed() {
                new_volume = Some(v);
            }
        });
    });
    if let Some(v) = new_volume {
        *volume = v;
        a.set_volume(v);
    }
    if a.finished() && go.is_none() {
        go = next.clone(); // play on through the folder
        if go.is_none() {
            a.stop();
        }
    }
    if let Some(e) = &a.error {
        ui.add_space(14.0);
        ui.vertical_centered(|ui| ui.label(RichText::new(e).color(Color32::from_rgb(0xE5, 0x39, 0x35))));
    }
    go
}
