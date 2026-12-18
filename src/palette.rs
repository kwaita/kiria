//! The command palette (Ctrl+Shift+P).

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, vec2, Align2, Color32, FontId, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers,
    Order, RichText, Sense,
};
use egui_material3::{material_symbol::material_symbol_text, ColorRole};

use crate::editor::EditCommand;
use crate::theme;
use crate::topbar::{self, Action};

#[derive(Clone)]
pub struct Cmd {
    pub title: String,
    pub icon: &'static str,
    pub shortcut: Option<KeyboardShortcut>,
    pub action: Action,
}

fn cmd(title: &str, icon: &'static str, shortcut: Option<KeyboardShortcut>, action: Action) -> Cmd {
    Cmd {
        title: title.to_owned(),
        icon,
        shortcut,
        action,
    }
}

pub fn all_commands() -> Vec<Cmd> {
    let k = |m, key| Some(KeyboardShortcut::new(m, key));
    vec![
        cmd("New File", "note_add", Some(topbar::SC_NEW), Action::NewFile),
        cmd("Open File…", "file_open", Some(topbar::SC_OPEN), Action::OpenFile),
        cmd("Open Folder…", "folder_open", Some(topbar::SC_OPEN_FOLDER), Action::OpenFolder),
        cmd("Save", "save", Some(topbar::SC_SAVE), Action::Save),
        cmd("Save As…", "save_as", Some(topbar::SC_SAVE_AS), Action::SaveAs),
        cmd("Close File", "close", Some(topbar::SC_CLOSE), Action::CloseTab),
        cmd("Undo", "undo", k(Modifiers::COMMAND, Key::Z), Action::Edit(EditCommand::Undo)),
        cmd("Redo", "redo", k(Modifiers::COMMAND, Key::Y), Action::Edit(EditCommand::Redo)),
        cmd("Cut", "content_cut", k(Modifiers::COMMAND, Key::X), Action::Edit(EditCommand::Cut)),
        cmd("Copy", "content_copy", k(Modifiers::COMMAND, Key::C), Action::Edit(EditCommand::Copy)),
        cmd("Paste", "content_paste", k(Modifiers::COMMAND, Key::V), Action::Edit(EditCommand::Paste)),
        cmd("Select All", "select_all", k(Modifiers::COMMAND, Key::A), Action::Edit(EditCommand::SelectAll)),
        cmd("Find in File", "search", Some(topbar::SC_FIND), Action::Find),
        cmd("Replace in File", "find_replace", Some(topbar::SC_REPLACE), Action::Replace),
        cmd("Find Next", "keyboard_arrow_down", Some(topbar::SC_FIND_NEXT), Action::FindNext),
        cmd("Find Previous", "keyboard_arrow_up", Some(topbar::SC_FIND_PREV), Action::FindPrev),
        cmd("Find in Files", "manage_search", Some(topbar::SC_FIND_FILES), Action::FindInFiles),
        cmd("Open Settings", "settings", Some(topbar::SC_SETTINGS), Action::Settings),
        cmd("Toggle Light / Dark Theme", "palette", None, Action::ToggleTheme),
        cmd("Toggle Syntax Highlighting", "code", None, Action::ToggleSyntax),
        cmd("Toggle Word Wrap", "wrap_text", Some(topbar::SC_WRAP), Action::ToggleWordWrap),
        cmd("Add Cursor Above", "keyboard_arrow_up", Some(topbar::SC_CURSOR_UP), Action::Edit(EditCommand::AddCursorAbove)),
        cmd("Add Cursor Below", "keyboard_arrow_down", Some(topbar::SC_CURSOR_DOWN), Action::Edit(EditCommand::AddCursorBelow)),
        cmd("Markdown: Open Preview", "visibility", Some(topbar::SC_PREVIEW), Action::PreviewMarkdown),
        cmd("Toggle Autosave", "save", None, Action::ToggleAutosave),
        cmd("Increase Font Size", "text_fields", None, Action::FontBigger),
        cmd("Decrease Font Size", "text_fields", None, Action::FontSmaller),
        cmd("Refresh Explorer", "refresh", None, Action::RefreshExplorer),
        cmd("Keyboard Shortcuts", "keyboard", None, Action::Shortcuts),
        cmd("About Kiria", "info", None, Action::About),
        cmd("Open Keyboard Shortcuts (keybindings.json)", "keyboard", None, Action::OpenKeybindings),
        cmd("Export Markdown as HTML", "html", None, Action::ExportHtml),
        cmd("Go to Line…", "arrow_forward", Some(topbar::SC_GOTO_LINE), Action::GoToLineDialog),
        cmd("Go to Symbol…", "data_object", Some(topbar::SC_GOTO_SYMBOL), Action::GoToSymbol),
        cmd("Format Document", "format_align_left", Some(topbar::SC_FORMAT), Action::FormatDocument),
        cmd("Pin / Unpin Tab", "push_pin", None, Action::PinTab),
        cmd("Reopen Closed Tab", "restore_page", Some(topbar::SC_REOPEN_TAB), Action::ReopenClosedTab),
        cmd("Run", "play_arrow", Some(topbar::SC_RUN), Action::Run),
        cmd("Stop", "stop", Some(topbar::SC_STOP), Action::StopRun),
        cmd("LSP: Trigger Completion", "code", Some(topbar::SC_COMPLETION), Action::LspCompletion),
        cmd("LSP: Show Hover Information", "info", None, Action::LspHover),
        cmd("LSP: Go to Definition", "open_in_new", Some(topbar::SC_LSP_DEFINITION), Action::LspDefinition),
        cmd("LSP: Find References", "share", Some(topbar::SC_LSP_REFERENCES), Action::LspReferences),
        cmd("LSP: Format Document", "format_align_left", None, Action::LspFormat),
        cmd("Debug: Start", "bug_report", None, Action::DebugStart),
        cmd("Debug: Continue", "play_arrow", None, Action::DebugContinue),
        cmd("Debug: Step Over", "redo", None, Action::DebugStepOver),
        cmd("Debug: Step Into", "arrow_downward", None, Action::DebugStepInto),
        cmd("Debug: Step Out", "arrow_upward", None, Action::DebugStepOut),
        cmd("Debug: Toggle Breakpoint", "circle", None, Action::DebugToggleBreakpoint),
        cmd("Debug: Stop", "stop", None, Action::DebugStop),
        cmd("New Terminal", "terminal", Some(topbar::SC_TERMINAL), Action::ToggleTerminal),
        cmd("Quit", "exit_to_app", Some(topbar::SC_QUIT), Action::Quit),
    ]
}

#[derive(Default)]
pub struct PaletteState {
    pub query: String,
    pub selected: usize,
    pub fresh: bool,
}

pub enum Outcome {
    Open,
    Close,
    Run(Action),
    OpenFile(PathBuf),
}

/// One row in the palette: a command or a file (Quick Open).
#[derive(Clone)]
enum Item {
    Cmd(Cmd),
    File { path: PathBuf, name: String, rel: String },
}

/// Lower is better; `None` if `query` is not a subsequence of `title`.
fn score(query: &str, title: &str) -> Option<i32> {
    let t: Vec<char> = title.to_lowercase().chars().collect();
    let mut ti = 0usize;
    let mut total = 0i32;
    let mut last: Option<usize> = None;
    for qc in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let pos = (ti..t.len()).find(|&i| t[i] == qc)?;
        total += (pos - ti) as i32;
        if last.is_some_and(|l| l + 1 == pos) {
            total -= 3;
        }
        if pos == 0 || t[pos - 1] == ' ' {
            total -= 2;
        }
        last = Some(pos);
        ti = pos + 1;
    }
    Some(total)
}

fn results(query: &str, cmds: &[Cmd], files: &[PathBuf], root: Option<&Path>) -> Vec<Item> {
    let q = query.trim();
    let mut out: Vec<Item> = Vec::new();
    // ":42" (or just "42") jumps to a line.
    let digits = q.trim_start_matches(':').trim();
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(n) = digits.parse::<usize>() {
            out.push(Item::Cmd(cmd(&format!("Go to line {n}"), "arrow_forward", None, Action::GoToLine(n))));
        }
    }
    // "@ name": symbols of the current file.
    if let Some(rest) = q.strip_prefix('@') {
        let rest = rest.trim();
        let mut hits: Vec<(i32, Item)> = cmds
            .iter()
            .filter(|c| c.title.starts_with("@ "))
            .filter_map(|c| {
                let name = &c.title[2..];
                if rest.is_empty() { Some((0, Item::Cmd(Cmd { title: name.to_string(), ..c.clone() }))) } else { score(rest, name).map(|s| (s, Item::Cmd(Cmd { title: name.to_string(), ..c.clone() }))) }
            })
            .collect();
        if rest.is_empty() {
            return hits.into_iter().map(|(_, i)| i).collect();
        }
        hits.sort_by_key(|(s, _)| *s);
        return hits.into_iter().map(|(_, i)| i).collect();
    }
    let cmds: Vec<Cmd> = cmds.iter().filter(|c| !c.title.starts_with("@ ")).cloned().collect();
    let cmds = &cmds[..];
    if q.is_empty() {
        out.extend(cmds.iter().cloned().map(Item::Cmd));
        return out;
    }
    // Commands and files are ranked together (Quick Open): typing a file
    // name lists matching files of the opened folder.
    let mut scored: Vec<(i32, Item)> = cmds
        .iter()
        .filter_map(|c| score(q, &c.title).map(|s| (s, Item::Cmd(c.clone()))))
        .collect();
    let mut file_hits: Vec<(i32, Item)> = Vec::new();
    for p in files {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // File names count more than whole paths; slightly worse than a command match.
        let s = score(q, &name).map(|s| s + 1).or_else(|| {
            let rel = root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).to_string_lossy().into_owned();
            score(q, &rel).map(|s| s + 40)
        });
        if let Some(s) = s {
            let rel = root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).display().to_string();
            file_hits.push((s, Item::File { path: p.clone(), name, rel }));
        }
    }
    file_hits.sort_by_key(|(s, _)| *s);
    file_hits.truncate(40);
    scored.extend(file_hits);
    scored.sort_by_key(|(s, _)| *s);
    out.extend(scored.into_iter().map(|(_, i)| i));
    out
}

pub fn show(
    ctx: &egui::Context,
    st: &mut PaletteState,
    cmds: &[Cmd],
    files: &[PathBuf],
    root: Option<&Path>,
) -> Outcome {
    let c = |role| theme::color(ctx, role);
    let mut outcome = Outcome::Open;

    // Keyboard first, so the text field does not swallow the keys.
    let (up, down, enter, esc) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::Enter),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });

    // Dimmed backdrop: a click outside the palette closes it.
    let screen = ctx.content_rect();
    egui::Area::new(Id::unique("kiria_palette_backdrop"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let r = ui.allocate_response(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(110));
            if r.clicked() {
                outcome = Outcome::Close;
            }
        });

    let list = results(&st.query, cmds, files, root);
    if !list.is_empty() {
        if down {
            st.selected = (st.selected + 1) % list.len();
        }
        if up {
            st.selected = (st.selected + list.len() - 1) % list.len();
        }
        st.selected = st.selected.min(list.len() - 1);
    }

    egui::Area::new(Id::unique("kiria_palette"))
        .order(Order::Tooltip)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 70.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(c(ColorRole::SurfaceContainerHigh))
                .stroke(egui::Stroke::new(1.0, c(ColorRole::OutlineVariant)))
                .corner_radius(14)
                .inner_margin(Margin::same(10))
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(90),
                })
                .show(ui, |ui| {
                    ui.set_width(580.0);
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut st.query)
                            .hint_text("Type a command or a file name…   (:42 goes to a line)")
                            .desired_width(f32::INFINITY)
                            .margin(Margin::symmetric(10, 8))
                            .font(FontId::proportional(16.0)),
                    );
                    if st.fresh {
                        edit.request_focus();
                        st.fresh = false;
                    }
                    if edit.changed() {
                        st.selected = 0;
                    }
                    ui.add_space(6.0);

                    if list.is_empty() {
                        ui.label(
                            RichText::new("No matching commands or files")
                                .color(c(ColorRole::OnSurfaceVariant)),
                        );
                    }
                    let visible = 9usize;
                    let first = st.selected.saturating_sub(visible - 1);
                    for (i, item) in list.iter().enumerate().skip(first).take(visible) {
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
                        let selected = i == st.selected;
                        if selected {
                            ui.painter()
                                .rect_filled(rect, 8.0, c(ColorRole::PrimaryContainer).gamma_multiply(0.55));
                        } else if resp.hovered() {
                            ui.painter()
                                .rect_filled(rect, 8.0, c(ColorRole::SurfaceContainerHighest));
                        }
                        if resp.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                            st.selected = i;
                        }
                        let fg = c(ColorRole::OnSurface);
                        let (icon, title, detail): (&str, &str, Option<String>) = match item {
                            Item::Cmd(cmd) => (
                                cmd.icon,
                                cmd.title.as_str(),
                                cmd.shortcut.as_ref().map(|sc| ui.ctx().format_shortcut(sc)),
                            ),
                            Item::File { name, rel, .. } => ("description", name.as_str(), Some(rel.clone())),
                        };
                        ui.painter().text(
                            rect.left_center() + vec2(12.0, 0.0),
                            Align2::LEFT_CENTER,
                            material_symbol_text(icon),
                            FontId::proportional(19.0),
                            c(ColorRole::OnSurfaceVariant),
                        );
                        let title_pos = rect.left_center() + vec2(44.0, 0.0);
                        let title_rect = ui.painter().text(
                            title_pos,
                            Align2::LEFT_CENTER,
                            title,
                            FontId::proportional(14.5),
                            fg,
                        );
                        if let Some(d) = detail {
                            let is_file = matches!(item, Item::File { .. });
                            let max_chars = if is_file { 52 } else { 24 };
                            let shown: String = if d.chars().count() > max_chars {
                                let tail: String = d.chars().rev().take(max_chars - 1).collect::<Vec<_>>().into_iter().rev().collect();
                                format!("…{tail}")
                            } else {
                                d
                            };
                            let right = rect.right_center() - vec2(12.0, 0.0);
                            if right.x - 40.0 > title_rect.right() {
                                ui.painter().text(
                                    right,
                                    Align2::RIGHT_CENTER,
                                    shown,
                                    FontId::proportional(12.5),
                                    c(ColorRole::OnSurfaceVariant),
                                );
                            }
                        }
                        if resp.clicked() {
                            outcome = match item {
                                Item::Cmd(cmd) => Outcome::Run(cmd.action),
                                Item::File { path, .. } => Outcome::OpenFile(path.clone()),
                            };
                        }
                    }
            });
        });

    if enter {
        outcome = match list.get(st.selected) {
            Some(Item::Cmd(cmd)) => Outcome::Run(cmd.action),
            Some(Item::File { path, .. }) => Outcome::OpenFile(path.clone()),
            None => outcome,
        };
    }
    if esc {
        outcome = Outcome::Close;
    }
    outcome
}
