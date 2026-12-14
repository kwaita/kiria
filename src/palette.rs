//! The command palette (Ctrl+Shift+P).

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
        cmd("Toggle Autosave", "save", None, Action::ToggleAutosave),
        cmd("Increase Font Size", "text_fields", None, Action::FontBigger),
        cmd("Decrease Font Size", "text_fields", None, Action::FontSmaller),
        cmd("Refresh Explorer", "refresh", None, Action::RefreshExplorer),
        cmd("Keyboard Shortcuts", "keyboard", None, Action::Shortcuts),
        cmd("About Kiria", "info", None, Action::About),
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

fn results(query: &str, cmds: &[Cmd]) -> Vec<Cmd> {
    let q = query.trim();
    let mut out: Vec<Cmd> = Vec::new();
    // ":42" (or just "42") jumps to a line.
    let digits = q.trim_start_matches(':').trim();
    if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(n) = digits.parse::<usize>() {
            out.push(cmd(&format!("Go to line {n}"), "arrow_forward", None, Action::GoToLine(n)));
        }
    }
    if q.is_empty() {
        out.extend(cmds.iter().cloned());
        return out;
    }
    let mut scored: Vec<(i32, &Cmd)> = cmds
        .iter()
        .filter_map(|c| score(q, &c.title).map(|s| (s, c)))
        .collect();
    scored.sort_by_key(|(s, _)| *s);
    out.extend(scored.into_iter().map(|(_, c)| c.clone()));
    out
}

pub fn show(ctx: &egui::Context, st: &mut PaletteState, cmds: &[Cmd]) -> Outcome {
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

    let list = results(&st.query, cmds);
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
                            .hint_text("Type a command…   (or :42 to go to a line)")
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
                            RichText::new("No matching commands")
                                .color(c(ColorRole::OnSurfaceVariant)),
                        );
                    }
                    let visible = 9usize;
                    let first = st.selected.saturating_sub(visible - 1);
                    for (i, cmd) in list.iter().enumerate().skip(first).take(visible) {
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
                        ui.painter().text(
                            rect.left_center() + vec2(12.0, 0.0),
                            Align2::LEFT_CENTER,
                            material_symbol_text(cmd.icon),
                            FontId::proportional(19.0),
                            c(ColorRole::OnSurfaceVariant),
                        );
                        ui.painter().text(
                            rect.left_center() + vec2(44.0, 0.0),
                            Align2::LEFT_CENTER,
                            &cmd.title,
                            FontId::proportional(14.5),
                            fg,
                        );
                        if let Some(sc) = &cmd.shortcut {
                            ui.painter().text(
                                rect.right_center() - vec2(12.0, 0.0),
                                Align2::RIGHT_CENTER,
                                ui.ctx().format_shortcut(sc),
                                FontId::proportional(12.5),
                                c(ColorRole::OnSurfaceVariant),
                            );
                        }
                        if resp.clicked() {
                            outcome = Outcome::Run(cmd.action);
                        }
                    }
                });
        });

    if enter {
        if let Some(cmd) = list.get(st.selected) {
            outcome = Outcome::Run(cmd.action);
        }
    }
    if esc {
        outcome = Outcome::Close;
    }
    outcome
}
