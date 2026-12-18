//! An integrated terminal: a real pseudo-terminal running the user's shell,
//! a `vt100` screen model, and an egui renderer / keyboard mapper.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, vec2, Color32, Event, EventFilter, FontId, Key, Modifiers, Pos2, Rect, Sense};
use egui_material3::ColorRole;
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};

use crate::theme;

pub struct Terminal {
    pub id: u64,
    pub title: String,
    parser: Arc<Mutex<vt100::Parser>>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    exited: Arc<AtomicBool>,
    size: (u16, u16),
    /// Selection in screen cells: (row, col) start and end.
    sel: Option<((u16, u16), (u16, u16))>,
    want_focus: bool,
}

/// What the terminal tab asks the app to do.
pub enum TermAct {
    Close,
}

/// The shell to start: PowerShell on Windows, `$SHELL` elsewhere.
pub fn default_shell() -> (String, Vec<String>) {
    if cfg!(windows) {
        let in_path = |n: &str| {
            std::env::var_os("PATH")
                .and_then(|p| std::env::split_paths(&p).map(|d| d.join(n)).find(|p| p.is_file()))
        };
        if let Some(path) = in_path("pwsh.exe") {
            (path.to_string_lossy().into_owned(), vec!["-NoLogo".into()])
        } else if let Some(path) = in_path("powershell.exe") {
            (path.to_string_lossy().into_owned(), vec!["-NoLogo".into()])
        } else if let Some(windows) = std::env::var_os("WINDIR") {
            let path = PathBuf::from(windows).join("System32/WindowsPowerShell/v1.0/powershell.exe");
            if path.is_file() {
                (path.to_string_lossy().into_owned(), vec!["-NoLogo".into()])
            } else {
                let shell = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
                (shell.to_string_lossy().into_owned(), vec![])
            }
        } else {
            let shell = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
            (shell.to_string_lossy().into_owned(), vec![])
        }
    } else {
        let sh = std::env::var("SHELL").ok().filter(|s| Path::new(s).exists()).unwrap_or_else(|| {
            if Path::new("/bin/bash").exists() { "/bin/bash".into() } else { "/bin/sh".into() }
        });
        (sh, vec![])
    }
}

impl Terminal {
    pub fn spawn(id: u64, title: String, cwd: &Path, ctx: &egui::Context) -> Result<Self, String> {
        let (cmd, args) = default_shell();
        Self::spawn_command(id, title, cwd, &cmd, &args, ctx)
    }

    pub fn spawn_command(
        id: u64,
        title: String,
        cwd: &Path,
        program: &str,
        args: &[String],
        ctx: &egui::Context,
    ) -> Result<Self, String> {
        let (rows, cols) = (24u16, 80u16);
        let pair = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| e.to_string())?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(if cwd.is_dir() { cwd } else { Path::new(".") });
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        let child = pair.slave.spawn_command(cmd).map_err(|e| format!("Could not start {program}: {e}"))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;

        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, 5000)));
        let exited = Arc::new(AtomicBool::new(false));
        {
            let (parser, exited, ctx) = (parser.clone(), exited.clone(), ctx.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut p) = parser.lock() {
                                p.process(&buf[..n]);
                            }
                            ctx.request_repaint();
                        }
                    }
                }
                exited.store(true, Ordering::SeqCst);
                ctx.request_repaint();
            });
        }
        Ok(Self {
            id,
            title,
            parser,
            writer,
            master: pair.master,
            child,
            exited,
            size: (rows, cols),
            sel: None,
            want_focus: true,
        })
    }

    pub fn send(&mut self, text: &str) {
        let _ = self.writer.write_all(text.as_bytes());
        let _ = self.writer.flush();
    }

    fn send_bytes(&mut self, b: &[u8]) {
        let _ = self.writer.write_all(b);
        let _ = self.writer.flush();
        if let Ok(mut p) = self.parser.lock() {
            p.set_scrollback(0);
        }
    }

    /// Do not grab keyboard focus when the tab first appears (used by Run).
    pub fn no_autofocus(&mut self) {
        self.want_focus = false;
    }

    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    fn selected_text(&self) -> Option<String> {
        let ((r0, c0), (r1, c1)) = self.sel?;
        let (a, b) = if (r0, c0) <= (r1, c1) { ((r0, c0), (r1, c1)) } else { ((r1, c1), (r0, c0)) };
        let p = self.parser.lock().ok()?;
        let screen = p.screen();
        let (_, cols) = screen.size();
        let mut out = String::new();
        for r in a.0..=b.0 {
            let from = if r == a.0 { a.1 } else { 0 };
            let to = if r == b.0 { b.1 } else { cols - 1 };
            let mut line = String::new();
            for c in from..=to.min(cols - 1) {
                match screen.cell(r, c) {
                    Some(cell) if !cell.is_wide_continuation() => {
                        let t = cell.contents();
                        line.push_str(if t.is_empty() { " " } else { &t });
                    }
                    _ => {}
                }
            }
            out.push_str(line.trim_end());
            if r != b.0 {
                out.push('\n');
            }
        }
        (!out.trim().is_empty()).then_some(out)
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<TermAct> {
        let ctx = ui.ctx().clone();
        let c = |r| theme::color(&ctx, r);
        let bg = c(ColorRole::SurfaceContainerLowest);
        let fg = c(ColorRole::OnSurface);
        let full = ui.available_rect_before_wrap();
        ui.painter().rect_filled(full, 0.0, bg);
        let rect = full.shrink2(vec2(10.0, 6.0));

        let font = FontId::monospace(14.0);
        let (cw, ch) = ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
        let cols = ((rect.width() / cw).floor() as u16).max(10);
        let rows = ((rect.height() / ch).floor() as u16).max(3);
        if (rows, cols) != self.size {
            self.size = (rows, cols);
            let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
            if let Ok(mut p) = self.parser.lock() {
                p.set_size(rows, cols);
            }
        }

        let id = egui::Id::unique(("kiria_terminal", self.id));
        let resp = ui.interact(full, id, Sense::click_and_drag());
        if resp.clicked() || resp.drag_started() || self.want_focus {
            resp.request_focus();
            self.want_focus = false;
        }
        let focused = ui.memory(|m| m.has_focus(id));
        if focused {
            // Keep Tab / arrows / Esc for the shell instead of moving UI focus.
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
                )
            });
        }

        // ---- mouse: selection and scrolling
        let cell_at = |p: Pos2| -> (u16, u16) {
            let col = (((p.x - rect.left()) / cw).floor().max(0.0) as u16).min(cols - 1);
            let row = (((p.y - rect.top()) / ch).floor().max(0.0) as u16).min(rows - 1);
            (row, col)
        };
        if resp.drag_started() {
            if let Some(p) = resp.interact_pointer_pos() {
                let cell = cell_at(p);
                self.sel = Some((cell, cell));
            }
        } else if resp.dragged() {
            if let (Some(p), Some((a, _))) = (resp.interact_pointer_pos(), self.sel) {
                self.sel = Some((a, cell_at(p)));
            }
        } else if resp.clicked() {
            self.sel = None;
        }
        if resp.hovered() {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            if dy.abs() > 0.5 {
                let lines = (dy / ch).round() as i64;
                if let Ok(mut p) = self.parser.lock() {
                    let cur = p.screen().scrollback() as i64;
                    p.set_scrollback((cur + lines).max(0) as usize);
                }
            }
        }

        // ---- keyboard
        let mut act = None;
        let exited = self.has_exited();
        if focused {
            let events = ui.input(|i| i.events.clone());
            let app_cursor = self.parser.lock().map(|p| p.screen().application_cursor()).unwrap_or(false);
            let bracketed = self.parser.lock().map(|p| p.screen().bracketed_paste()).unwrap_or(false);
            for ev in events {
                if exited {
                    if matches!(ev, Event::Key { pressed: true, .. }) {
                        act = Some(TermAct::Close);
                    }
                    continue;
                }
                match ev {
                    Event::Text(t) => {
                        self.sel = None;
                        self.send_bytes(t.as_bytes());
                    }
                    Event::Paste(t) => {
                        if bracketed {
                            self.send_bytes(format!("\x1b[200~{t}\x1b[201~").as_bytes());
                        } else {
                            self.send_bytes(t.replace("\r\n", "\n").replace('\n', "\r").as_bytes());
                        }
                    }
                    Event::Key { key, pressed: true, modifiers, .. } => {
                        // Copy a selection with Ctrl+C / Ctrl+Shift+C; otherwise it is ^C.
                        if modifiers.ctrl && matches!(key, Key::C) {
                            if let Some(t) = self.selected_text() {
                                ctx.copy_text(t);
                                self.sel = None;
                                continue;
                            }
                        }
                        if modifiers.ctrl && matches!(key, Key::V) {
                            continue; // handled as Event::Paste
                        }
                        if let Some(b) = key_bytes(key, modifiers, app_cursor) {
                            self.send_bytes(&b);
                        }
                    }
                    _ => {}
                }
            }
        }

        // ---- paint
        let painter = ui.painter().with_clip_rect(full);
        let Ok(mut parser) = self.parser.lock() else { return act };
        let scrollback = parser.screen().scrollback();
        let screen = parser.screen();
        let (srows, scols) = screen.size();
        let sel = self.sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let sel_col = c(ColorRole::Primary).gamma_multiply(0.45);
        for r in 0..srows.min(rows) {
            let y = rect.top() + r as f32 * ch;
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = f32::INFINITY;
            let mut col = 0u16;
            while col < scols.min(cols) {
                let Some(cell) = screen.cell(r, col) else {
                    col += 1;
                    continue;
                };
                if cell.is_wide_continuation() {
                    col += 1;
                    continue;
                }
                let (mut f, mut b) = (cell_color(cell.fgcolor(), fg, true), cell_color(cell.bgcolor(), bg, false));
                if cell.inverse() {
                    std::mem::swap(&mut f, &mut b);
                    if cell.bgcolor() == vt100::Color::Default {
                        b = fg;
                    }
                    if cell.fgcolor() == vt100::Color::Default {
                        f = bg;
                    }
                }
                if cell.bold() && cell.fgcolor() == vt100::Color::Default {
                    f = Color32::WHITE.gamma_multiply(0.95);
                }
                let w = if cell.is_wide() { 2.0 } else { 1.0 };
                let x = rect.left() + col as f32 * cw;
                if b != bg {
                    painter.rect_filled(Rect::from_min_size(Pos2::new(x, y), vec2(cw * w, ch)), 0.0, b);
                }
                if let Some((a, z)) = sel {
                    if (r, col) >= a && (r, col) <= z {
                        painter.rect_filled(Rect::from_min_size(Pos2::new(x, y), vec2(cw * w, ch)), 0.0, sel_col);
                    }
                }
                let text = cell.contents();
                let text = if text.is_empty() { " ".to_string() } else { text };
                job.append(
                    &text,
                    // Advance by whole cells even if a glyph's own width differs.
                    if job.text.is_empty() { x - rect.left() } else { 0.0 },
                    egui::TextFormat {
                        font_id: font.clone(),
                        color: f,
                        italics: cell.italic(),
                        underline: if cell.underline() { egui::Stroke::new(1.0, f) } else { egui::Stroke::NONE },
                        ..Default::default()
                    },
                );
                col += if cell.is_wide() { 2 } else { 1 };
            }
            if !job.text.trim().is_empty() {
                let galley = painter.layout_job(job);
                painter.galley(Pos2::new(rect.left(), y), galley, fg);
            }
        }
        // Cursor.
        if scrollback == 0 && !screen.hide_cursor() {
            let (cr, cc) = screen.cursor_position();
            let r = Rect::from_min_size(Pos2::new(rect.left() + cc as f32 * cw, rect.top() + cr as f32 * ch), vec2(cw, ch));
            if focused {
                painter.rect_filled(r, 0.0, fg.gamma_multiply(0.85));
                if let Some(cell) = screen.cell(cr, cc) {
                    let t = cell.contents();
                    if !t.is_empty() {
                        painter.text(r.left_top(), egui::Align2::LEFT_TOP, t, font.clone(), bg);
                    }
                }
            } else {
                painter.rect_stroke(r, 0.0, egui::Stroke::new(1.0, fg.gamma_multiply(0.7)), egui::StrokeKind::Inside);
            }
        }
        drop(parser);

        if exited {
            let msg = "Process completed. Press any key to close this terminal.";
            let r = Rect::from_min_size(Pos2::new(full.left() + 12.0, full.bottom() - 34.0), vec2(full.width() - 24.0, 24.0));
            painter.rect_filled(r, 8.0, c(ColorRole::SurfaceContainerHigh));
            painter.text(r.center(), egui::Align2::CENTER_CENTER, msg, FontId::proportional(13.0), fg);
        }
        act
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn cell_color(c: vt100::Color, default: Color32, is_fg: bool) -> Color32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(i) => ansi256(i, is_fg),
    }
}

fn ansi256(i: u8, _fg: bool) -> Color32 {
    const BASE: [(u8, u8, u8); 16] = [
        (0x1e, 0x1e, 0x1e),
        (0xcd, 0x31, 0x31),
        (0x0d, 0xbc, 0x79),
        (0xe5, 0xe5, 0x10),
        (0x24, 0x72, 0xc8),
        (0xbc, 0x3f, 0xbc),
        (0x11, 0xa8, 0xcd),
        (0xe5, 0xe5, 0xe5),
        (0x66, 0x66, 0x66),
        (0xf1, 0x4c, 0x4c),
        (0x23, 0xd1, 0x8b),
        (0xf5, 0xf5, 0x43),
        (0x3b, 0x8e, 0xea),
        (0xd6, 0x70, 0xd6),
        (0x29, 0xb8, 0xdb),
        (0xff, 0xff, 0xff),
    ];
    match i {
        0..=15 => {
            let (r, g, b) = BASE[i as usize];
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let n = i - 16;
            let lvl = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(lvl(n / 36), lvl((n / 6) % 6), lvl(n % 6))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            Color32::from_rgb(v, v, v)
        }
    }
}

/// Bytes the shell expects for a key press (printable text arrives as `Event::Text`).
fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let csi = |c: char| -> Vec<u8> {
        if m.shift || m.ctrl || m.alt {
            let mods = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
            format!("\x1b[1;{mods}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    let tilde = |n: u8| format!("\x1b[{n}~").into_bytes();
    Some(match key {
        Key::Enter => b"\r".to_vec(),
        Key::Backspace => if m.ctrl { vec![0x17] } else { vec![0x7f] },
        Key::Tab => if m.shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() },
        Key::Escape => vec![0x1b],
        Key::ArrowUp => csi('A'),
        Key::ArrowDown => csi('B'),
        Key::ArrowRight => csi('C'),
        Key::ArrowLeft => csi('D'),
        Key::Home => csi('H'),
        Key::End => csi('F'),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::F1 => b"\x1bOP".to_vec(),
        Key::F2 => b"\x1bOQ".to_vec(),
        Key::F3 => b"\x1bOR".to_vec(),
        Key::F4 => b"\x1bOS".to_vec(),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        k if m.ctrl && !m.shift => {
            // Ctrl+A .. Ctrl+Z, plus a few punctuation keys.
            let name = k.name();
            let ch = name.chars().next().filter(|_| name.chars().count() == 1)?;
            match ch.to_ascii_uppercase() {
                c @ 'A'..='Z' => vec![c as u8 - b'A' + 1],
                '[' => vec![0x1b],
                '\\' => vec![0x1c],
                ']' => vec![0x1d],
                _ => return None,
            }
        }
        _ => return None,
    })
}

#[allow(dead_code)]
pub fn cwd_for(root: Option<&Path>, doc: Option<&Path>) -> PathBuf {
    root.map(Path::to_path_buf)
        .or_else(|| doc.and_then(Path::parent).map(Path::to_path_buf))
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_to_the_bytes_shells_expect() {
        let none = Modifiers::NONE;
        let ctrl = Modifiers { ctrl: true, ..Modifiers::NONE };
        assert_eq!(key_bytes(Key::Enter, none, false).unwrap(), b"\r");
        assert_eq!(key_bytes(Key::ArrowUp, none, false).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(Key::ArrowUp, none, true).unwrap(), b"\x1bOA");
        assert_eq!(key_bytes(Key::ArrowLeft, ctrl, false).unwrap(), b"\x1b[1;5D");
        assert_eq!(key_bytes(Key::C, ctrl, false).unwrap(), vec![3]);
        assert_eq!(key_bytes(Key::D, ctrl, false).unwrap(), vec![4]);
        assert_eq!(key_bytes(Key::Delete, none, false).unwrap(), b"\x1b[3~");
        assert!(key_bytes(Key::A, none, false).is_none(), "plain letters come as text");
    }

    #[test]
    fn palette_covers_cube_and_greys() {
        assert_eq!(ansi256(196, true), Color32::from_rgb(255, 0, 0));
        assert_eq!(ansi256(232, true), Color32::from_rgb(8, 8, 8));
        assert_eq!(ansi256(1, true), Color32::from_rgb(0xcd, 0x31, 0x31));
    }

    #[cfg(windows)]
    #[test]
    fn default_windows_shell_runs_commands() {
        let ctx = egui::Context::default();
        let cwd = std::env::current_dir().unwrap();
        let mut t = Terminal::spawn(1, "t".into(), &cwd, &ctx).unwrap();
        t.send("echo kiria-terminal-ok\r");
        let mut seen = false;
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let p = t.parser.lock().unwrap();
            if p.screen().contents().contains("kiria-terminal-ok") {
                seen = true;
                break;
            }
        }
        assert!(seen, "shell output reached the screen model");
        t.send("exit\r");
    }

    #[cfg(unix)]
    #[test]
    fn a_real_shell_runs_commands() {
        let ctx = egui::Context::default();
        let mut t = Terminal::spawn_command(1, "t".into(), Path::new("/tmp"), "/bin/sh", &[], &ctx).unwrap();
        t.send("echo kiria-$((20+22))\n");
        let mut seen = false;
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let p = t.parser.lock().unwrap();
            if p.screen().contents().contains("kiria-42") {
                seen = true;
                break;
            }
        }
        assert!(seen, "shell output reached the screen model");
        t.send("exit\n");
        for _ in 0..60 {
            if t.has_exited() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(t.has_exited());
    }
}
