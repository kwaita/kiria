//! Markdown preview: parses with pulldown-cmark and draws with egui.
//! Supports the usual GitHub-flavoured pieces (tables, task lists, code
//! blocks, images) plus the small subset of inline HTML READMEs rely on
//! (`<p align="center">`, `<img>`, `<a>`, `<br>`, `<h1>`, `<b>`, ...).

use std::path::Path;

use eframe::egui::{
    self, vec2, Align, Color32, FontId, Layout, OpenUrl, RichText, Sense, Ui,
};
use egui_material3::{material_symbol::material_symbol_text, ColorRole};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::highlight::{self, Lang, Palette};
use crate::theme;

#[derive(Clone, Default)]
struct Style {
    bold: u32,
    italic: u32,
    strike: u32,
    underline: u32,
    code: u32,
    link: Option<String>,
}

#[derive(Clone)]
enum Inline {
    Text(String, Style),
    Image {
        src: String,
        alt: String,
        w: Option<f32>,
        h: Option<f32>,
        link: Option<String>,
    },
    Break,
}

enum Block {
    Para {
        inl: Vec<Inline>,
        indent: usize,
        quote: usize,
        center: bool,
        heading: u8,
        bullet: Option<String>,
    },
    Code { lang: String, text: String, indent: usize },
    Rule,
    Table { rows: Vec<Vec<Vec<Inline>>>, header_rows: usize },
}

// ------------------------------------------------------------------- parsing

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    cur: Vec<Inline>,
    style: Style,
    heading: u8,
    lists: Vec<Option<u64>>,
    quote: usize,
    center: Vec<bool>,
    bullet: Option<String>,
    code: Option<(String, String)>,
    image: Option<(String, String)>,
    table: Option<(Vec<Vec<Vec<Inline>>>, usize)>,
    row: Option<Vec<Vec<Inline>>>,
}

impl Builder {
    fn flush(&mut self) {
        if self.cur.is_empty() && self.bullet.is_none() {
            return;
        }
        self.blocks.push(Block::Para {
            inl: std::mem::take(&mut self.cur),
            indent: self.lists.len().saturating_sub(1),
            quote: self.quote,
            center: self.center.last().copied().unwrap_or(false),
            heading: self.heading,
            bullet: self.bullet.take(),
        });
    }

    fn text(&mut self, s: &str) {
        if self.code.is_some() {
            if let Some((_, t)) = &mut self.code {
                t.push_str(s);
            }
        } else if let Some((_, alt)) = &mut self.image {
            alt.push_str(s);
        } else {
            self.cur.push(Inline::Text(s.to_owned(), self.style.clone()));
        }
    }

    fn html(&mut self, html: &str) {
        let mut rest = html;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("<!--") {
                rest = after.find("-->").map_or("", |e| &after[e + 3..]);
            } else if rest.starts_with('<')
                && rest[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '/')
                && rest.contains('>')
            {
                let end = rest.find('>').unwrap();
                self.tag(&rest[1..end]);
                rest = &rest[end + 1..];
            } else {
                let next = rest[1..].find('<').map_or(rest.len(), |i| i + 1);
                let chunk = decode_entities(&rest[..next]);
                let collapsed = collapse_ws(&chunk);
                if !collapsed.trim().is_empty() {
                    self.cur.push(Inline::Text(collapsed, self.style.clone()));
                }
                rest = &rest[next..];
            }
        }
    }

    fn tag(&mut self, inner: &str) {
        let closing = inner.starts_with('/');
        let inner = inner.trim_start_matches('/').trim_end_matches('/').trim();
        let (name, attrs) = match inner.find(char::is_whitespace) {
            Some(i) => (inner[..i].to_ascii_lowercase(), parse_attrs(&inner[i..])),
            None => (inner.to_ascii_lowercase(), Vec::new()),
        };
        let attr = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        let counter = |v: &mut u32| {
            if closing {
                *v = v.saturating_sub(1)
            } else {
                *v += 1
            }
        };
        match name.as_str() {
            "br" => self.cur.push(Inline::Break),
            "p" | "div" | "center" | "section" | "header" | "footer" | "article" | "nav" | "main" => {
                self.flush();
                if closing {
                    self.center.pop();
                } else {
                    let inherit = self.center.last().copied().unwrap_or(false);
                    let c = name == "center" || attr("align").is_some_and(|a| a.eq_ignore_ascii_case("center"));
                    self.center.push(c || inherit);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.flush();
                if closing {
                    self.heading = 0;
                    self.center.pop();
                } else {
                    self.heading = name.as_bytes()[1] - b'0';
                    let inherit = self.center.last().copied().unwrap_or(false);
                    let c = attr("align").is_some_and(|a| a.eq_ignore_ascii_case("center"));
                    self.center.push(c || inherit);
                }
            }
            "img" => {
                if let Some(src) = attr("src") {
                    let num = |k: &str| attr(k).and_then(|v| v.trim_end_matches("px").parse::<f32>().ok());
                    self.cur.push(Inline::Image {
                        src,
                        alt: attr("alt").unwrap_or_default(),
                        w: num("width"),
                        h: num("height"),
                        link: self.style.link.clone(),
                    });
                }
            }
            "a" => self.style.link = if closing { None } else { attr("href") },
            "b" | "strong" => counter(&mut self.style.bold),
            "i" | "em" => counter(&mut self.style.italic),
            "s" | "strike" | "del" => counter(&mut self.style.strike),
            "u" | "ins" => counter(&mut self.style.underline),
            "code" | "kbd" | "tt" => counter(&mut self.style.code),
            "summary" => {
                self.flush();
                counter(&mut self.style.bold);
            }
            "hr" => {
                self.flush();
                self.blocks.push(Block::Rule);
            }
            "li" => {
                self.flush();
                if !closing {
                    self.bullet = Some("•  ".into());
                }
            }
            "ul" | "ol" | "details" | "table" | "tr" | "td" | "th" | "blockquote" | "pre" => self.flush(),
            _ => {}
        }
    }
}

fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && b[i].is_whitespace() {
            i += 1;
        }
        let start = i;
        while i < b.len() && !b[i].is_whitespace() && b[i] != '=' {
            i += 1;
        }
        let name: String = b[start..i].iter().collect::<String>().to_ascii_lowercase();
        if name.is_empty() {
            break;
        }
        while i < b.len() && b[i].is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < b.len() && b[i] == '=' {
            i += 1;
            while i < b.len() && b[i].is_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == '"' || b[i] == '\'') {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    value.push(b[i]);
                    i += 1;
                }
                i += 1;
            } else {
                while i < b.len() && !b[i].is_whitespace() {
                    value.push(b[i]);
                    i += 1;
                }
            }
        }
        out.push((name, decode_entities(&value)));
    }
    out
}

fn decode_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

fn parse(text: &str) -> Vec<Block> {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut b = Builder::default();
    for ev in Parser::new_ext(text, opts) {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Paragraph => b.flush(),
                Tag::Heading { level, .. } => {
                    b.flush();
                    b.heading = level as u8;
                }
                Tag::BlockQuote(_) => {
                    b.flush();
                    b.quote += 1;
                }
                Tag::CodeBlock(kind) => {
                    b.flush();
                    let lang = match kind {
                        CodeBlockKind::Fenced(l) => l.split_whitespace().next().unwrap_or("").to_owned(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    b.code = Some((lang, String::new()));
                }
                Tag::List(first) => {
                    b.flush();
                    b.lists.push(first);
                }
                Tag::Item => {
                    b.flush();
                    let bullet = match b.lists.last_mut() {
                        Some(Some(n)) => {
                            let s = format!("{n}.  ");
                            *n += 1;
                            s
                        }
                        _ => "•  ".to_owned(),
                    };
                    b.bullet = Some(bullet);
                }
                Tag::Emphasis => b.style.italic += 1,
                Tag::Strong => b.style.bold += 1,
                Tag::Strikethrough => b.style.strike += 1,
                Tag::Link { dest_url, .. } => b.style.link = Some(dest_url.to_string()),
                Tag::Image { dest_url, .. } => b.image = Some((dest_url.to_string(), String::new())),
                Tag::Table(_) => {
                    b.flush();
                    b.table = Some((Vec::new(), 0));
                }
                Tag::TableHead | Tag::TableRow => b.row = Some(Vec::new()),
                Tag::TableCell => b.flush(),
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph => b.flush(),
                TagEnd::Heading(_) => {
                    b.flush();
                    b.heading = 0;
                }
                TagEnd::BlockQuote(_) => {
                    b.flush();
                    b.quote = b.quote.saturating_sub(1);
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, text)) = b.code.take() {
                        let indent = b.lists.len().saturating_sub(1);
                        b.blocks.push(Block::Code { lang, text, indent });
                    }
                }
                TagEnd::List(_) => {
                    b.flush();
                    b.lists.pop();
                }
                TagEnd::Item => b.flush(),
                TagEnd::Emphasis => b.style.italic = b.style.italic.saturating_sub(1),
                TagEnd::Strong => b.style.bold = b.style.bold.saturating_sub(1),
                TagEnd::Strikethrough => b.style.strike = b.style.strike.saturating_sub(1),
                TagEnd::Link => b.style.link = None,
                TagEnd::Image => {
                    if let Some((src, alt)) = b.image.take() {
                        let link = b.style.link.clone();
                        b.cur.push(Inline::Image { src, alt, w: None, h: None, link });
                    }
                }
                TagEnd::TableCell => {
                    let cell = std::mem::take(&mut b.cur);
                    if let Some(row) = &mut b.row {
                        row.push(cell);
                    }
                }
                TagEnd::TableHead => {
                    if let (Some(row), Some((rows, h))) = (b.row.take(), &mut b.table) {
                        rows.push(row);
                        *h += 1;
                    }
                }
                TagEnd::TableRow => {
                    if let (Some(row), Some((rows, _))) = (b.row.take(), &mut b.table) {
                        rows.push(row);
                    }
                }
                TagEnd::Table => {
                    if let Some((rows, header_rows)) = b.table.take() {
                        b.blocks.push(Block::Table { rows, header_rows });
                    }
                }
                _ => {}
            },
            Event::Text(s) => b.text(&s),
            Event::Code(s) => {
                let mut st = b.style.clone();
                st.code += 1;
                b.cur.push(Inline::Text(s.to_string(), st));
            }
            Event::SoftBreak => b.text(" "),
            Event::HardBreak => b.cur.push(Inline::Break),
            Event::Rule => {
                b.flush();
                b.blocks.push(Block::Rule);
            }
            Event::TaskListMarker(done) => {
                let icon = if done { "check_box" } else { "check_box_outline_blank" };
                b.bullet = Some(format!("{}  ", material_symbol_text(icon)));
            }
            Event::Html(s) | Event::InlineHtml(s) => b.html(&s),
            _ => {}
        }
    }
    b.flush();
    b.blocks
}

// ----------------------------------------------------------------- rendering

fn lang_of(tag: &str) -> Lang {
    match tag.to_ascii_lowercase().as_str() {
        "html" | "xml" | "htm" => Lang::Html,
        "py" | "python" => Lang::Python,
        "css" => Lang::Css,
        "js" | "javascript" | "jsx" | "mjs" | "ts" | "typescript" => Lang::Js,
        "json" | "jsonc" => Lang::Json,
        _ => Lang::None,
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 && i + 2 <= b.len() - 1 {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A URI egui can load, or None (remote images without the `remote-images` feature, missing files).
fn image_uri(src: &str, base: Option<&Path>) -> Option<String> {
    if src.starts_with("http://") || src.starts_with("https://") {
        return cfg!(feature = "remote-images").then(|| src.to_owned());
    }
    let path = if let Some(p) = src.strip_prefix("file://") {
        std::path::PathBuf::from(percent_decode(p))
    } else {
        let p = std::path::PathBuf::from(percent_decode(src.split(['?', '#']).next().unwrap_or(src)));
        if p.is_absolute() {
            p
        } else {
            base?.join(p)
        }
    };
    path.is_file().then(|| format!("file://{}", path.display()))
}

struct Env<'a> {
    base: Option<&'a Path>,
    pal: Palette,
    on_surface: Color32,
    muted: Color32,
    primary: Color32,
    code_bg: Color32,
}

fn heading_size(h: u8) -> f32 {
    match h {
        1 => 30.0,
        2 => 24.0,
        3 => 19.5,
        4 => 16.5,
        5 => 15.0,
        6 => 14.0,
        _ => 14.5,
    }
}

fn text_rich(s: &str, st: &Style, heading: u8, quote: bool, bold_all: bool, env: &Env) -> RichText {
    let mut t = RichText::new(s);
    let size = heading_size(heading);
    t = t.size(size);
    let mut color = if quote { env.muted } else { env.on_surface };
    if st.bold > 0 || heading > 0 || bold_all {
        t = t.strong();
    }
    if st.italic > 0 {
        t = t.italics();
    }
    if st.strike > 0 {
        t = t.strikethrough();
    }
    if st.underline > 0 {
        t = t.underline();
    }
    if st.code > 0 {
        t = t.monospace().size(size - 1.0).background_color(env.code_bg);
    }
    if st.link.is_some() {
        color = env.primary;
        t = t.underline();
    }
    t.color(color)
}

fn open(ui: &Ui, url: &str) {
    ui.ctx().open_url(OpenUrl::new_tab(url));
}

fn draw_image(ui: &mut Ui, env: &Env, src: &str, alt: &str, w: Option<f32>, h: Option<f32>, link: &Option<String>) {
    let avail = ui.available_width().max(60.0);
    match image_uri(src, env.base) {
        Some(uri) => {
            let max = vec2(w.unwrap_or(avail).min(avail), h.unwrap_or(4000.0));
            let img = egui::Image::new(uri).fit_to_original_size(1.0).max_size(max);
            if let Some(url) = link {
                let r = ui.add(img.sense(Sense::click())).on_hover_text(url);
                if r.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if r.clicked() {
                    open(ui, url);
                }
            } else {
                ui.add(img);
            }
        }
        None => {
            let label = if alt.is_empty() { "image" } else { alt };
            let rt = RichText::new(format!("{}  {label}", material_symbol_text("image")))
                .color(env.muted)
                .background_color(env.code_bg);
            let r = ui.label(rt).on_hover_text(src);
            if let (true, Some(url)) = (r.clicked(), link) {
                open(ui, url);
            }
        }
    }
}

fn draw_inline(ui: &mut Ui, env: &Env, it: &Inline, heading: u8, quote: bool, bold_all: bool) {
    match it {
        Inline::Text(s, st) => {
            let rt = text_rich(s, st, heading, quote, bold_all, env);
            if let Some(url) = &st.link {
                let r = ui
                    .add(egui::Label::new(rt).sense(Sense::click()))
                    .on_hover_text(url);
                if r.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if r.clicked() {
                    open(ui, url);
                }
            } else {
                ui.label(rt);
            }
        }
        Inline::Image { src, alt, w, h, link } => draw_image(ui, env, src, alt, *w, *h, link),
        Inline::Break => ui.end_row(),
    }
}

/// Width an inline item will take (used to centre rows).
fn measure(ui: &Ui, env: &Env, it: &Inline, heading: u8, avail: f32) -> f32 {
    match it {
        Inline::Text(s, st) => {
            let rt = text_rich(s, st, heading, false, false, env);
            let galley = egui::WidgetText::from(rt).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body);
            galley.size().x
        }
        Inline::Image { src, w, h, .. } => match image_uri(src, env.base) {
            Some(uri) => {
                let cap = w.unwrap_or(avail).min(avail);
                let img = egui::Image::new(uri);
                match img.load_for_size(ui.ctx(), vec2(avail, 4000.0)) {
                    Ok(egui::load::TexturePoll::Ready { texture }) => {
                        let mut size = texture.size;
                        if let Some(h) = h {
                            if size.y > *h {
                                size *= h / size.y;
                            }
                        }
                        size.x.min(cap)
                    }
                    _ => {
                        ui.ctx().request_repaint();
                        w.unwrap_or(0.0).min(avail)
                    }
                }
            }
            None => 90.0,
        },
        Inline::Break => 0.0,
    }
}

fn draw_inlines(ui: &mut Ui, env: &Env, inl: &[Inline], center: bool, heading: u8, quote: bool, bold_all: bool, bullet: &Option<String>) {
    if !center {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 3.0);
            if let Some(b) = bullet {
                ui.label(RichText::new(b).size(heading_size(heading)).color(env.muted));
            }
            for it in inl {
                draw_inline(ui, env, it, heading, quote, bold_all);
            }
        });
        return;
    }
    // Centred: pack items into rows ourselves and centre each row.
    let avail = ui.available_width();
    let mut rows: Vec<Vec<(&Inline, f32)>> = vec![Vec::new()];
    let mut x = 0.0;
    for it in inl {
        if matches!(it, Inline::Break) {
            rows.push(Vec::new());
            x = 0.0;
            continue;
        }
        let w = measure(ui, env, it, heading, avail);
        if x + w > avail && !rows.last().unwrap().is_empty() {
            rows.push(Vec::new());
            x = 0.0;
        }
        rows.last_mut().unwrap().push((it, w));
        x += w + 4.0;
    }
    for row in rows {
        if row.is_empty() {
            continue;
        }
        let total: f32 = row.iter().map(|(_, w)| w).sum::<f32>() + 4.0 * (row.len() as f32 - 1.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add_space(((avail - total) / 2.0).max(0.0));
            for (it, _) in row {
                draw_inline(ui, env, it, heading, quote, bold_all);
            }
        });
    }
}

/// Draws `text` as rendered Markdown. `base` resolves relative image paths.
pub fn show(ui: &mut Ui, text: &str, base: Option<&Path>, dark: bool) {
    let ctx = ui.ctx().clone();
    let c = |r| theme::color(&ctx, r);
    let env = Env {
        base,
        pal: Palette::from_theme(&ctx, dark),
        on_surface: c(ColorRole::OnSurface),
        muted: c(ColorRole::OnSurfaceVariant),
        primary: c(ColorRole::Primary),
        code_bg: c(ColorRole::SurfaceContainerHighest),
    };
    let blocks = parse(text);

    ui.set_max_width(ui.available_width().min(900.0));
    for (bi, block) in blocks.iter().enumerate() {
        match block {
            Block::Para { inl, indent, quote, center, heading, bullet } => {
                let r = ui
                    .horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(*indent as f32 * 24.0 + *quote as f32 * 14.0);
                        ui.vertical(|ui| {
                            draw_inlines(ui, &env, inl, *center, *heading, *quote > 0, false, bullet);
                        });
                    })
                    .response;
                if *quote > 0 {
                    let x = r.rect.left() + *indent as f32 * 24.0 + 2.0;
                    ui.painter().rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(x, r.rect.top()),
                            egui::pos2(x + 3.0, r.rect.bottom()),
                        ),
                        1.5,
                        env.primary.gamma_multiply(0.7),
                    );
                }
                if *heading > 0 && *heading <= 2 {
                    ui.add_space(2.0);
                    ui.separator();
                }
                ui.add_space(if *heading > 0 { 8.0 } else { 6.0 });
            }
            Block::Code { lang, text, indent } => {
                ui.horizontal(|ui| {
                    ui.add_space(*indent as f32 * 24.0);
                    egui::Frame::new()
                        .fill(env.code_bg)
                        .corner_radius(6)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            let font = FontId::monospace(13.5);
                            let job = highlight::build_job(text.trim_end_matches('\n'), lang_of(lang), &env.pal, &font, f32::INFINITY);
                            egui::ScrollArea::horizontal()
                                .id_salt(("md_code", bi))
                                .auto_shrink([true, true])
                                .show(ui, |ui| {
                                    ui.add(egui::Label::new((*job).clone()).wrap_mode(egui::TextWrapMode::Extend));
                                });
                        });
                });
                ui.add_space(8.0);
            }
            Block::Rule => {
                ui.separator();
                ui.add_space(6.0);
            }
            Block::Table { rows, header_rows } => {
                egui::Frame::new()
                    .stroke(egui::Stroke::new(1.0, c(ColorRole::OutlineVariant)))
                    .corner_radius(4)
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        egui::Grid::new(("md_table", bi))
                            .striped(true)
                            .spacing([18.0, 8.0])
                            .show(ui, |ui| {
                                for (ri, row) in rows.iter().enumerate() {
                                    for cell in row {
                                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                            for it in cell {
                                                draw_inline(ui, &env, it, 0, false, ri < *header_rows);
                                            }
                                        });
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(8.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paras(text: &str) -> Vec<(String, bool, u8)> {
        parse(text)
            .into_iter()
            .filter_map(|b| match b {
                Block::Para { inl, center, heading, .. } => Some((
                    inl.iter()
                        .map(|i| match i {
                            Inline::Text(s, _) => s.clone(),
                            Inline::Image { src, .. } => format!("[img {src}]"),
                            Inline::Break => "\n".into(),
                        })
                        .collect::<String>(),
                    center,
                    heading,
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn headings_lists_and_tasks() {
        let p = paras("# Title\n\n- one\n- two\n\n1. a\n");
        assert_eq!(p[0], ("Title".into(), false, 1));
        assert_eq!(p[1].0, "one");
        assert_eq!(p.len(), 4);
    }

    #[test]
    fn html_centered_logo_with_badges() {
        let md = "<p align=\"center\">\n  <img src=\"logo.png\" width=\"120\">\n  <a href=\"https://x.y\"><img src=\"b.svg\" alt=\"b\"></a>\n</p>\n\nHello <b>world</b><br>next";
        let blocks = parse(md);
        let mut centered_imgs = 0;
        for b in &blocks {
            if let Block::Para { inl, center: true, .. } = b {
                centered_imgs += inl.iter().filter(|i| matches!(i, Inline::Image { .. })).count();
            }
        }
        assert_eq!(centered_imgs, 2);
        let linked = blocks.iter().any(|b| matches!(b, Block::Para { inl, .. } if inl.iter().any(|i| matches!(i, Inline::Image { link: Some(_), .. }))));
        assert!(linked);
    }

    #[test]
    fn code_tables_images() {
        let blocks = parse("```py\nprint(1)\n```\n\n|a|b|\n|-|-|\n|1|2|\n\n![alt](pic.png)\n");
        assert!(matches!(&blocks[0], Block::Code { lang, .. } if lang == "py"));
        assert!(matches!(&blocks[1], Block::Table { rows, header_rows: 1 } if rows.len() == 2));
        assert!(blocks.iter().any(|b| matches!(b, Block::Para { inl, .. } if matches!(inl[0], Inline::Image { .. }))));
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b.png"), "a b.png");
    }
}
