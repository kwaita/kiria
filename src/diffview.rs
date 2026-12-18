//! The Diff tab: a unified diff of one file or of a whole commit.

use eframe::egui::{self, vec2, Align2, Color32, FontId, Rect, RichText, Sense};
use egui_material3::{material_symbol::material_symbol_text, ColorRole};

use crate::git::Change;
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug)]
pub struct DLine {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<DLine>,
    /// The file header plus this hunk: enough for `git apply -R`.
    pub patch: String,
}

#[derive(Clone, Debug)]
pub struct DiffFile {
    pub path: String,
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
}

#[derive(Clone, Debug)]
pub enum Source {
    /// A file in the work tree, against HEAD.
    File(Change),
    Commit { hash: String, short: String, subject: String },
}

pub struct DiffView {
    pub id: u64,
    pub source: Source,
    pub title: String,
    /// Author / date / message of a commit.
    pub preamble: String,
    pub files: Vec<DiffFile>,
    pub error: Option<String>,
}

/// What the tab asks the app to do.
pub enum DiffAct {
    Reload,
    RevertHunk(String),
    OpenFile(String),
}

pub fn parse(text: &str) -> (String, Vec<DiffFile>) {
    let mut preamble = String::new();
    let mut files: Vec<DiffFile> = Vec::new();
    let mut file_header = String::new();
    let (mut old_no, mut new_no) = (0u32, 0u32);
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest.rsplit_once(" b/").map(|(_, p)| p.to_string()).unwrap_or_else(|| rest.to_string());
            files.push(DiffFile { path, hunks: Vec::new(), added: 0, removed: 0, binary: false });
            file_header = format!("{line}\n");
            continue;
        }
        let Some(file) = files.last_mut() else {
            preamble.push_str(line);
            preamble.push('\n');
            continue;
        };
        if line.starts_with("@@") {
            // @@ -a,b +c,d @@ context
            let nums: Vec<&str> = line.split_whitespace().collect();
            let parse_start = |s: &str| s.trim_start_matches(['-', '+']).split(',').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(1);
            old_no = nums.get(1).map(|s| parse_start(s)).unwrap_or(1);
            new_no = nums.get(2).map(|s| parse_start(s)).unwrap_or(1);
            file.hunks.push(Hunk { header: line.to_string(), lines: Vec::new(), patch: format!("{file_header}{line}\n") });
            continue;
        }
        match file.hunks.last_mut() {
            None => {
                // Still in the file header (index, ---, +++, mode lines).
                if line.starts_with("Binary files") {
                    file.binary = true;
                }
                file_header.push_str(line);
                file_header.push('\n');
            }
            Some(h) => {
                let (kind, old, new) = match line.as_bytes().first() {
                    Some(b'+') => {
                        new_no += 1;
                        file.added += 1;
                        (LineKind::Added, None, Some(new_no - 1))
                    }
                    Some(b'-') => {
                        old_no += 1;
                        file.removed += 1;
                        (LineKind::Removed, Some(old_no - 1), None)
                    }
                    Some(b' ') => {
                        old_no += 1;
                        new_no += 1;
                        (LineKind::Context, Some(old_no - 1), Some(new_no - 1))
                    }
                    Some(b'\\') => {
                        h.patch.push_str(line);
                        h.patch.push('\n');
                        continue;
                    }
                    _ => continue, // blank trailing line
                };
                h.patch.push_str(line);
                h.patch.push('\n');
                h.lines.push(DLine { kind, old, new, text: line[1..].to_string() });
            }
        }
    }
    (preamble.trim().to_string(), files)
}

impl DiffView {
    pub fn new(id: u64, source: Source) -> Self {
        let title = match &source {
            Source::File(c) => format!("{} (diff)", c.path.rsplit('/').next().unwrap_or(&c.path)),
            Source::Commit { short, .. } => format!("Commit {short}"),
        };
        Self { id, source, title, preamble: String::new(), files: Vec::new(), error: None }
    }

    pub fn set_text(&mut self, result: Result<String, String>) {
        match result {
            Ok(t) => {
                let (pre, files) = parse(&t);
                self.preamble = pre;
                self.files = files;
                self.error = None;
            }
            Err(e) => {
                self.files.clear();
                self.error = Some(e);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<DiffAct> {
        let ctx = ui.ctx().clone();
        let c = |r| theme::color(&ctx, r);
        let muted = c(ColorRole::OnSurfaceVariant);
        let on = c(ColorRole::OnSurface);
        let mut act = None;
        let working = matches!(self.source, Source::File(_));

        ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, c(ColorRole::SurfaceContainerLowest));
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(material_symbol_text("difference")).size(20.0).color(c(ColorRole::Primary)));
            ui.label(RichText::new(&self.title).strong().size(14.5));
            let adds: usize = self.files.iter().map(|f| f.added).sum();
            let dels: usize = self.files.iter().map(|f| f.removed).sum();
            ui.label(RichText::new(format!("+{adds}")).color(crate::explorer::GREEN).monospace());
            ui.label(RichText::new(format!("−{dels}")).color(crate::explorer::RED).monospace());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                let (r, resp) = ui.allocate_exact_size(vec2(30.0, 28.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(r, 14.0, on.gamma_multiply(0.12));
                }
                ui.painter().text(r.center(), Align2::CENTER_CENTER, material_symbol_text("refresh"), FontId::proportional(19.0), muted);
                if resp.on_hover_text("Reload the diff").clicked() {
                    act = Some(DiffAct::Reload);
                }
            });
        });
        ui.separator();

        if let Some(e) = &self.error {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| ui.label(RichText::new(e).color(crate::explorer::RED)));
            return act;
        }
        if self.files.is_empty() {
            ui.add_space(30.0);
            ui.vertical_centered(|ui| ui.label(RichText::new("No differences").color(muted).size(15.0)));
        }

        let add_bg = Color32::from_rgba_unmultiplied(0x4C, 0xAF, 0x50, 40);
        let del_bg = Color32::from_rgba_unmultiplied(0xE5, 0x39, 0x35, 44);
        const ROW: f32 = 19.0;
        let font = FontId::monospace(13.0);
        let id = self.id;
        egui::ScrollArea::both().id_salt(("kiria_diff", id)).auto_shrink([false, false]).show(ui, |ui| {
            if !self.preamble.is_empty() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    ui.label(RichText::new(&self.preamble).color(on).size(13.0));
                });
                ui.add_space(8.0);
            }
            let width = ui.available_width().max(900.0);
            for file in &self.files {
                // File header bar.
                let (r, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
                ui.painter().rect_filled(r, 0.0, c(ColorRole::SurfaceContainer));
                ui.painter().text(
                    r.left_center() + vec2(14.0, 0.0),
                    Align2::LEFT_CENTER,
                    format!("{}  {}", material_symbol_text("description"), file.path),
                    FontId::proportional(13.5),
                    on,
                );
                ui.painter().text(
                    r.right_center() - vec2(14.0, 0.0),
                    Align2::RIGHT_CENTER,
                    format!("+{}  −{}", file.added, file.removed),
                    FontId::monospace(12.5),
                    muted,
                );
                if working && resp.on_hover_text("Open the file").clicked() {
                    act = Some(DiffAct::OpenFile(file.path.clone()));
                }
                if file.binary {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(14.0);
                        ui.label(RichText::new("Binary file not shown").color(muted));
                    });
                }
                for hunk in &file.hunks {
                    let (hr, hresp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
                    ui.painter().rect_filled(hr, 0.0, c(ColorRole::SecondaryContainer).gamma_multiply(0.35));
                    ui.painter().text(hr.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, &hunk.header, FontId::monospace(12.0), muted);
                    if working {
                        let br = Rect::from_center_size(egui::pos2(hr.left() + width.min(ui.clip_rect().width()) - 56.0, hr.center().y), vec2(84.0, 20.0));
                        let bresp = ui.interact(br, hresp.id.with("revert"), Sense::click());
                        let hot = bresp.hovered();
                        ui.painter().rect_filled(br, 10.0, if hot { crate::explorer::RED.gamma_multiply(0.35) } else { on.gamma_multiply(0.10) });
                        ui.painter().text(br.center(), Align2::CENTER_CENTER, format!("{} Revert", material_symbol_text("undo")), FontId::proportional(12.0), on);
                        if bresp.on_hover_text("Undo just this change").clicked() {
                            act = Some(DiffAct::RevertHunk(hunk.patch.clone()));
                        }
                    }
                    for l in hunk.lines.iter().take(6000) {
                        let (r, _) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
                        let p = ui.painter();
                        match l.kind {
                            LineKind::Added => {
                                p.rect_filled(r, 0.0, add_bg);
                            }
                            LineKind::Removed => {
                                p.rect_filled(r, 0.0, del_bg);
                            }
                            LineKind::Context => {}
                        }
                        let num = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
                        p.text(egui::pos2(r.left() + 52.0, r.center().y), Align2::RIGHT_CENTER, num(l.old), font.clone(), muted.gamma_multiply(0.8));
                        p.text(egui::pos2(r.left() + 100.0, r.center().y), Align2::RIGHT_CENTER, num(l.new), font.clone(), muted.gamma_multiply(0.8));
                        let (sign, col) = match l.kind {
                            LineKind::Added => ("+", crate::explorer::GREEN),
                            LineKind::Removed => ("−", crate::explorer::RED),
                            LineKind::Context => (" ", on),
                        };
                        p.text(egui::pos2(r.left() + 112.0, r.center().y), Align2::LEFT_CENTER, sign, font.clone(), col);
                        p.text(egui::pos2(r.left() + 128.0, r.center().y), Align2::LEFT_CENTER, &l.text, font.clone(), on);
                    }
                }
                ui.add_space(14.0);
            }
        });
        act
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Dev <d@k>\n2 minutes ago\n\nMessage\n\ndiff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@ fn x\n one\n-two\n+TWO\n three\n@@ -10,2 +10,3 @@\n ten\n+added\n eleven\n\\ No newline at end of file\ndiff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n";

    #[test]
    fn parses_files_hunks_line_numbers_and_patches() {
        let (pre, files) = parse(SAMPLE);
        assert!(pre.starts_with("Dev <d@k>") && pre.contains("Message"));
        assert_eq!(files.len(), 2);
        let a = &files[0];
        assert_eq!((a.path.as_str(), a.added, a.removed, a.hunks.len()), ("a.txt", 2, 1, 2));
        let h = &a.hunks[0];
        assert_eq!(h.lines[1].kind, LineKind::Removed);
        assert_eq!((h.lines[1].old, h.lines[1].new), (Some(2), None));
        assert_eq!((h.lines[2].old, h.lines[2].new), (None, Some(2)));
        let h2 = &a.hunks[1];
        assert_eq!(h2.lines[1].new, Some(11));
        assert!(h.patch.starts_with("diff --git a/a.txt b/a.txt\nindex 1..2") && h.patch.contains("@@ -1,3 +1,3 @@"));
        assert!(!h.patch.contains("-10,2"), "a hunk's patch holds only that hunk");
        assert!(files[1].binary);
    }
}
