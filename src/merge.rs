//! Interactive resolver for standard Git conflict-marker files.

use std::path::PathBuf;

use eframe::egui::{self, RichText};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Current,
    Incoming,
    Both,
    Base,
}

enum Part {
    Text(String),
    Conflict {
        raw: String,
        current: String,
        base: Option<String>,
        incoming: String,
        choice: Option<Choice>,
        line: usize,
    },
}

pub enum Action {
    Apply(String),
    Close,
}

pub struct MergeView {
    pub id: u64,
    pub path: PathBuf,
    pub title: String,
    parts: Vec<Part>,
    output: String,
}

impl MergeView {
    pub fn parse(id: u64, path: PathBuf, text: &str) -> Result<Self, String> {
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let mut parts = Vec::new();
        let mut plain = String::new();
        let mut i = 0usize;
        while i < lines.len() {
            if !marker(lines[i], "<<<<<<<") {
                plain.push_str(lines[i]);
                i += 1;
                continue;
            }
            if !plain.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut plain)));
            }
            let start = i;
            i += 1;
            let mut current = String::new();
            while i < lines.len() && !marker(lines[i], "|||||||") && !marker(lines[i], "=======") {
                current.push_str(lines[i]);
                i += 1;
            }
            let base = if i < lines.len() && marker(lines[i], "|||||||") {
                i += 1;
                let mut value = String::new();
                while i < lines.len() && !marker(lines[i], "=======") {
                    value.push_str(lines[i]);
                    i += 1;
                }
                Some(value)
            } else {
                None
            };
            if i >= lines.len() || !marker(lines[i], "=======") {
                return Err(format!(
                    "Conflict starting on line {} has no separator.",
                    start + 1
                ));
            }
            i += 1;
            let mut incoming = String::new();
            while i < lines.len() && !marker(lines[i], ">>>>>>>") {
                incoming.push_str(lines[i]);
                i += 1;
            }
            if i >= lines.len() {
                return Err(format!(
                    "Conflict starting on line {} has no closing marker.",
                    start + 1
                ));
            }
            i += 1;
            let raw = lines[start..i].concat();
            parts.push(Part::Conflict {
                raw,
                current,
                base,
                incoming,
                choice: None,
                line: start + 1,
            });
        }
        if !plain.is_empty() {
            parts.push(Part::Text(plain));
        }
        if !parts.iter().any(|p| matches!(p, Part::Conflict { .. })) {
            return Err("No standard Git conflict markers were found in this file.".into());
        }
        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Ok(Self {
            id,
            path,
            title: format!("Resolve: {title}"),
            parts,
            output: text.to_owned(),
        })
    }

    fn compose(&self) -> String {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Conflict {
                    raw,
                    current,
                    base,
                    incoming,
                    choice,
                    ..
                } => match choice {
                    Some(Choice::Current) => out.push_str(current),
                    Some(Choice::Incoming) => out.push_str(incoming),
                    Some(Choice::Both) => {
                        out.push_str(current);
                        out.push_str(incoming);
                    }
                    Some(Choice::Base) => {
                        if let Some(base) = base {
                            out.push_str(base);
                        }
                    }
                    None => out.push_str(raw),
                },
            }
        }
        out
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let mut action = None;
        let mut choices_changed = false;
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.heading(&self.title);
                if ui.button("Close").clicked() {
                    action = Some(Action::Close);
                }
            });
            ui.label("Choose a side for each conflict, or edit the merged text below.");
            egui::ScrollArea::vertical()
                .id_salt(("merge_conflicts", self.id))
                .max_height(280.0)
                .show(ui, |ui| {
                    let mut conflict_index = 0usize;
                    for part in &mut self.parts {
                        let Part::Conflict {
                            current,
                            base,
                            incoming,
                            choice,
                            line,
                            ..
                        } = part
                        else {
                            continue;
                        };
                        conflict_index += 1;
                        ui.group(|ui| {
                            ui.label(
                                RichText::new(format!("Conflict {conflict_index} · line {line}"))
                                    .strong(),
                            );
                            ui.horizontal_wrapped(|ui| {
                                for (label, value) in [
                                    ("Keep Current", Choice::Current),
                                    ("Keep Incoming", Choice::Incoming),
                                    ("Keep Both", Choice::Both),
                                ] {
                                    if ui.selectable_label(*choice == Some(value), label).clicked()
                                    {
                                        *choice = Some(value);
                                        choices_changed = true;
                                    }
                                }
                                if base.is_some()
                                    && ui
                                        .selectable_label(
                                            *choice == Some(Choice::Base),
                                            "Keep Base",
                                        )
                                        .clicked()
                                {
                                    *choice = Some(Choice::Base);
                                    choices_changed = true;
                                }
                            });
                            ui.collapsing("Current / incoming", |ui| {
                                ui.label(RichText::new("Current").strong());
                                ui.label(RichText::new(current.as_str()).monospace());
                                if let Some(base) = base {
                                    ui.label(RichText::new("Base").strong());
                                    ui.label(RichText::new(base.as_str()).monospace());
                                }
                                ui.label(RichText::new("Incoming").strong());
                                ui.label(RichText::new(incoming.as_str()).monospace());
                            });
                        });
                    }
                });
            if choices_changed {
                self.output = self.compose();
            }
            ui.separator();
            ui.label("Merged result");
            ui.add(
                egui::TextEdit::multiline(&mut self.output)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(12)
                    .desired_width(f32::INFINITY),
            );
            let unresolved = self.output.lines().any(|line| marker(line, "<<<<<<<"));
            if ui
                .add_enabled(!unresolved, egui::Button::new("Apply Resolution"))
                .clicked()
            {
                action = Some(Action::Apply(self.output.clone()));
            }
        });
        action
    }
}

fn marker(line: &str, prefix: &str) -> bool {
    line.trim_end_matches(['\r', '\n']).starts_with(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_multiple_conflicts_and_optional_base() {
        let input =
            "before\n<<<<<<< ours\nold\n||||||| base\nbase\n=======\nnew\n>>>>>>> theirs\nafter\n";
        let mut view = MergeView::parse(1, PathBuf::from("src/a.rs"), input).unwrap();
        if let Part::Conflict { choice, .. } = &mut view.parts[1] {
            *choice = Some(Choice::Incoming);
        }
        assert_eq!(view.compose(), "before\nnew\nafter\n");
    }

    #[test]
    fn malformed_markers_report_the_missing_separator() {
        let err = match MergeView::parse(1, PathBuf::from("a"), "<<<<<<< ours\nold\n") {
            Ok(_) => panic!("malformed conflict was accepted"),
            Err(err) => err,
        };
        assert!(err.contains("no separator"));
    }
}
