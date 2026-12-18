//! Project-wide search and per-match replacement for the Explorer sidebar.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

use eframe::egui::{self, vec2, RichText};
use egui_material3::material_symbol::material_symbol_text;
use regex::{Regex, RegexBuilder};

use crate::docs::Doc;
use crate::theme;

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MATCHES: usize = 10_000;

#[derive(Clone, Debug)]
pub struct Match {
    pub path: PathBuf,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub line_start: usize,
    pub line_text: String,
    pub matched: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct MatchKey {
    path: PathBuf,
    start: usize,
    end: usize,
}

impl From<&Match> for MatchKey {
    fn from(hit: &Match) -> Self {
        Self {
            path: hit.path.clone(),
            start: hit.start,
            end: hit.end,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Action {
    Open(PathBuf),
    Ignore(Match),
    Replace(Match),
    ReplaceAll(Vec<Match>),
}

#[derive(Default)]
pub struct WorkspaceSearch {
    pub query: String,
    pub replacement: String,
    replacement_active: bool,
    matches: Vec<Match>,
    ignored: HashSet<MatchKey>,
    requested_query: String,
    requested_case_sensitive: bool,
    requested_regex: bool,
    requested_root: Option<PathBuf>,
    requested_revisions: Vec<(u64, u64)>,
    receiver: Option<Receiver<Vec<Match>>>,
    pub scanning: bool,
    pub case_sensitive: bool,
    pub use_regex: bool,
    error: Option<String>,
    matcher: Option<Regex>,
}

impl WorkspaceSearch {
    pub fn request_scan(
        &mut self,
        root: Option<PathBuf>,
        files: &[PathBuf],
        docs: &[Doc],
        force: bool,
    ) {
        let revisions: Vec<_> = docs.iter().map(|d| (d.id, d.rev)).collect();
        if self.query.trim().is_empty() {
            self.matches.clear();
            self.ignored.clear();
            self.receiver = None;
            self.scanning = false;
            self.error = None;
            self.matcher = None;
            self.requested_query.clear();
            return;
        }
        let changed = self.query != self.requested_query
            || self.case_sensitive != self.requested_case_sensitive
            || self.use_regex != self.requested_regex
            || root != self.requested_root
            || revisions != self.requested_revisions;
        if !force && !changed {
            return;
        }

        if self.query != self.requested_query
            || self.case_sensitive != self.requested_case_sensitive
            || self.use_regex != self.requested_regex
        {
            self.ignored.clear();
        }
        self.requested_query.clone_from(&self.query);
        self.requested_case_sensitive = self.case_sensitive;
        self.requested_regex = self.use_regex;
        self.requested_root = root;
        self.requested_revisions = revisions;

        let query = self.query.clone();
        let case_sensitive = self.case_sensitive;
        let use_regex = self.use_regex;
        let pattern = if use_regex {
            query.clone()
        } else {
            regex::escape(&query)
        };
        let regex = match RegexBuilder::new(&pattern)
            .case_insensitive(!case_sensitive)
            .build()
        {
            Ok(regex) => regex,
            Err(error) => {
                self.matches.clear();
                self.receiver = None;
                self.scanning = false;
                self.error = Some(error.to_string());
                self.matcher = None;
                return;
            }
        };
        self.error = None;
        self.matcher = Some(regex.clone());
        let paths = files.to_vec();
        let open_docs: HashMap<PathBuf, String> = docs
            .iter()
            .filter_map(|d| d.path.as_ref().map(|p| (p.clone(), d.text.clone())))
            .collect();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(scan(&paths, &open_docs, regex));
        });
        self.receiver = Some(rx);
        self.scanning = true;
    }

    pub fn poll(&mut self) {
        let Some(rx) = &self.receiver else { return };
        match rx.try_recv() {
            Ok(matches) => {
                self.matches = matches
                    .into_iter()
                    .filter(|m| !self.ignored.contains(&MatchKey::from(m)))
                    .collect();
                self.receiver = None;
                self.scanning = false;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.receiver = None;
                self.scanning = false;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }

    pub fn ignore(&mut self, hit: &Match) {
        self.ignored.insert(MatchKey::from(hit));
        self.matches
            .retain(|m| MatchKey::from(m) != MatchKey::from(hit));
    }

    pub fn remove(&mut self, hit: &Match) {
        self.matches
            .retain(|m| MatchKey::from(m) != MatchKey::from(hit));
    }

    pub fn clear_ignored_for(&mut self, path: &std::path::Path) {
        self.ignored.retain(|key| key.path != path);
    }

    pub fn replacement_for(&self, matched: &str) -> Option<String> {
        if !self.use_regex {
            return Some(self.replacement.clone());
        }
        let regex = self.matcher.as_ref()?;
        Some(
            regex
                .replace(matched, self.replacement.as_str())
                .into_owned(),
        )
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> (Vec<Action>, bool) {
        let mut actions = Vec::new();
        let mut rescan = false;
        ui.vertical(|ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.heading("Search");
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let field_width = ((ui.available_width() - 120.0) / 2.0).max(56.0);
                let query = ui.add_sized(
                    [field_width, 26.0],
                    egui::TextEdit::singleline(&mut self.query).hint_text("Search in files"),
                );
                if query.changed() {
                    rescan = true;
                }
                let replacement = ui.add_sized(
                    [field_width, 26.0],
                    egui::TextEdit::singleline(&mut self.replacement).hint_text("Replace with"),
                );
                if replacement.changed() {
                    self.replacement_active = true;
                    ui.ctx().request_repaint();
                }
                if ui
                    .add_enabled(
                        self.replacement_active && !self.matches.is_empty(),
                        egui::Button::new(material_symbol_text("swap_horiz"))
                            .min_size(vec2(26.0, 26.0)),
                    )
                    .on_hover_text("Replace all matches")
                    .clicked()
                {
                    actions.push(Action::ReplaceAll(self.matches.clone()));
                }
                if ui
                    .add_sized(
                        [26.0, 26.0],
                        egui::Button::new(material_symbol_text("match_case"))
                            .selected(self.case_sensitive)
                            .min_size(vec2(26.0, 26.0)),
                    )
                    .on_hover_text("Match case")
                    .clicked()
                {
                    self.case_sensitive = !self.case_sensitive;
                    rescan = true;
                }
                if ui
                    .add_sized(
                        [26.0, 26.0],
                        egui::Button::new(material_symbol_text("regular_expression"))
                            .selected(self.use_regex)
                            .min_size(vec2(26.0, 26.0)),
                    )
                    .on_hover_text("Use regular expression")
                    .clicked()
                {
                    self.use_regex = !self.use_regex;
                    rescan = true;
                }
            });
            ui.separator();
            if let Some(error) = &self.error {
                ui.colored_label(
                    egui::Color32::RED,
                    format!("Invalid regular expression: {error}"),
                );
            } else if self.scanning {
                ui.label(RichText::new("Searching…").color(theme::color(
                    ui.ctx(),
                    egui_material3::ColorRole::OnSurfaceVariant,
                )));
            } else if self.query.trim().is_empty() {
                ui.label("Type to search the workspace.");
            } else if self.matches.is_empty() {
                ui.label("No matches found.");
            } else {
                ui.label(format!("{} matches", self.matches.len()));
            }
            egui::ScrollArea::vertical()
                .id_salt("workspace_search_results")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for hit in &self.matches {
                        let preview = preview_line(
                            &hit.line_text,
                            hit.start - hit.line_start,
                            hit.end - hit.line_start,
                            &self
                                .replacement_for(&hit.matched)
                                .unwrap_or_else(|| self.replacement.clone()),
                        );
                        ui.group(|ui| {
                            let name = hit
                                .path
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| hit.path.display().to_string());
                            if ui
                                .selectable_label(false, format!("{name}:{}", hit.line))
                                .on_hover_text(hit.path.display().to_string())
                                .clicked()
                            {
                                actions.push(Action::Open(hit.path.clone()));
                            }
                            ui.label(
                                RichText::new(clip(&hit.line_text, 140))
                                    .monospace()
                                    .size(12.0),
                            );
                            if self.replacement_active {
                                ui.label(
                                    RichText::new(clip(&preview, 140))
                                        .monospace()
                                        .size(12.0)
                                        .color(theme::color(
                                            ui.ctx(),
                                            egui_material3::ColorRole::Primary,
                                        )),
                                );
                            }
                            ui.horizontal(|ui| {
                                if ui.small_button("Ignore").clicked() {
                                    actions.push(Action::Ignore(hit.clone()));
                                }
                                if self.replacement_active && ui.small_button("Replace").clicked() {
                                    actions.push(Action::Replace(hit.clone()));
                                }
                            });
                        });
                    }
                });
        });
        (actions, rescan)
    }
}

fn scan(files: &[PathBuf], open_docs: &HashMap<PathBuf, String>, regex: Regex) -> Vec<Match> {
    let mut out = Vec::new();
    for path in files {
        if out.len() >= MAX_MATCHES {
            break;
        }
        let owned;
        let text = if let Some(text) = open_docs.get(path) {
            text.as_str()
        } else {
            let Ok(meta) = fs::metadata(path) else {
                continue;
            };
            if meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(read) = fs::read_to_string(path) else {
                continue;
            };
            owned = read;
            &owned
        };
        let mut byte_offset = 0usize;
        for (line_idx, line) in text.split('\n').enumerate() {
            let mut cursor = 0usize;
            while cursor <= line.len() && out.len() < MAX_MATCHES {
                let Some(found) = regex.find(&line[cursor..]) else {
                    break;
                };
                let start = cursor + found.start();
                let end = cursor + found.end();
                out.push(Match {
                    path: path.clone(),
                    line: line_idx + 1,
                    start: byte_offset + start,
                    end: byte_offset + end,
                    line_start: byte_offset,
                    line_text: line.to_owned(),
                    matched: line[start..end].to_owned(),
                });
                cursor = if end > start {
                    end
                } else if start < line.len() {
                    start + line[start..].chars().next().unwrap().len_utf8()
                } else {
                    line.len() + 1
                };
            }
            byte_offset += line.len() + 1;
            if out.len() >= MAX_MATCHES {
                break;
            }
        }
    }
    out
}

fn preview_line(line: &str, start: usize, end: usize, replacement: &str) -> String {
    let start = start.min(line.len());
    let end = end.min(line.len()).max(start);
    if !line.is_char_boundary(start) || !line.is_char_boundary(end) {
        return line.to_owned();
    }
    format!("{}{}{}", &line[..start], replacement, &line[end..])
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{out}…")
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_and_case_matching_use_exact_byte_ranges() {
        assert_eq!(preview_line("café foo", 6, 9, "bar"), "café bar");
    }

    #[test]
    fn scans_each_match_with_line_and_file_position() {
        let path = PathBuf::from("src/main.rs");
        let docs = HashMap::from([(path.clone(), "fn main() {\n let foo = foo;\n}".to_owned())]);
        let hits = scan(
            &[path],
            &docs,
            RegexBuilder::new("foo")
                .case_insensitive(false)
                .build()
                .unwrap(),
        );
        assert_eq!(hits.len(), 2);
        assert_eq!((hits[0].line, hits[0].start, hits[0].end), (2, 17, 20));
        assert_eq!((hits[1].line, hits[1].start, hits[1].end), (2, 23, 26));
    }

    #[test]
    fn scan_supports_case_insensitive_and_regular_expression_matches() {
        let path = PathBuf::from("src/main.rs");
        let docs = HashMap::from([(path.clone(), "foo FOO foo42".to_owned())]);
        let regex = RegexBuilder::new("foo\\w*")
            .case_insensitive(true)
            .build()
            .unwrap();
        let hits = scan(&[path], &docs, regex);
        assert_eq!(
            hits.iter()
                .map(|hit| hit.matched.as_str())
                .collect::<Vec<_>>(),
            ["foo", "FOO", "foo42"]
        );
    }

    #[test]
    fn regex_replacement_expands_capture_groups() {
        let mut search = WorkspaceSearch {
            query: "(foo)(\\w*)".into(),
            replacement: "$2-$1".into(),
            use_regex: true,
            ..WorkspaceSearch::default()
        };
        search.matcher = Some(Regex::new(&search.query).unwrap());
        assert_eq!(search.replacement_for("foo42").as_deref(), Some("42-foo"));
    }
}
