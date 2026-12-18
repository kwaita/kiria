//! The top bar: logo, File / Edit / Help menus, search field, theme toggle.

use eframe::egui::{
    self, vec2, Align, Key, KeyboardShortcut, Layout, Margin, Modifiers, Rect, RichText,
};
use egui_material3::{
    icon_button_standard,
    menu::{menu_item, MaterialMenu},
    search::{MaterialSearch, SearchViewMode, Suggestion},
    ColorRole, MaterialButton,
};

use crate::editor::EditCommand;
use crate::search::SearchState;
use crate::theme;

const CMD: Modifiers = Modifiers::COMMAND;
const CMD_SHIFT: Modifiers = Modifiers {
    command: true,
    shift: true,
    ..Modifiers::NONE
};

pub const SC_NEW: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::N);
pub const SC_OPEN: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::O);
pub const SC_OPEN_FOLDER: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::O);
pub const SC_SAVE: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::S);
pub const SC_SAVE_AS: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::S);
pub const SC_CLOSE: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::W);
pub const SC_QUIT: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::Q);
pub const SC_FIND: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::F);
pub const SC_REPLACE: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::H);
pub const SC_FIND_FILES: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::F);
pub const SC_PALETTE: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::P);
pub const SC_SETTINGS: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::Comma);
pub const SC_WRAP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::Z);
pub const SC_PREVIEW: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::M);
pub const SC_LIVE_PREVIEW: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers { alt: true, command: true, ..Modifiers::NONE }, Key::M);
pub const SC_GOTO_LINE: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::G);
pub const SC_GOTO_SYMBOL: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::O);
pub const SC_COMPLETION: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::Space);
pub const SC_LSP_DEFINITION: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F12);
pub const SC_LSP_REFERENCES: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::F12);
pub const SC_REOPEN_TAB: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::T);
pub const SC_FORMAT: KeyboardShortcut = KeyboardShortcut::new(Modifiers { alt: true, shift: true, ..Modifiers::NONE }, Key::F);
pub const SC_RUN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F5);
pub const SC_STOP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::SHIFT, Key::F5);
pub const SC_TERMINAL: KeyboardShortcut = KeyboardShortcut::new(CMD, Key::Backtick);
pub const SC_CURSOR_UP: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::ArrowUp);
pub const SC_CURSOR_DOWN: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::ArrowDown);
pub const SC_FIND_NEXT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F3);
pub const SC_FIND_PREV: KeyboardShortcut = KeyboardShortcut::new(Modifiers::SHIFT, Key::F3);

pub const SEARCH_ID: &str = "hac_search";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewFile,
    OpenFile,
    OpenFolder,
    Save,
    SaveAs,
    CloseTab,
    Quit,
    Edit(EditCommand),
    Find,
    Replace,
    FindNext,
    FindPrev,
    FindInFiles,
    ToggleTheme,
    ToggleSyntax,
    ToggleWordWrap,
    PreviewMarkdown,
    LivePreview,
    ExportHtml,
    OpenKeybindings,
    GoToLineDialog,
    GoToSymbol,
    OpenRecent(usize),
    Run,
    StopRun,
    NewTerminal,
    ToggleTerminal,
    ReopenClosedTab,
    PinTab,
    FormatDocument,
    ToggleMinimap,
    ToggleAutosave,
    FontBigger,
    FontSmaller,
    RefreshExplorer,
    Settings,
    Palette,
    GoToLine(usize),
    About,
    Shortcuts,
    /// Open search result number `n` (suggestion index).
    OpenHit(usize),
    /// Enter was pressed in the search field: search the whole folder.
    SearchProject,
    LspCompletion,
    LspHover,
    LspDefinition,
    LspReferences,
    LspFormat,
    DebugStart,
    DebugContinue,
    DebugStop,
    DebugStepOver,
    DebugStepInto,
    DebugStepOut,
    DebugToggleBreakpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    File,
    Edit,
    Run,
    Help,
}

enum Entry {
    Item {
        label: String,
        icon: &'static str,
        shortcut: Option<KeyboardShortcut>,
        action: Action,
    },
    Separator,
}

fn item(
    label: impl Into<String>,
    icon: &'static str,
    shortcut: Option<KeyboardShortcut>,
    action: Action,
) -> Entry {
    Entry::Item {
        label: label.into(),
        icon,
        shortcut,
        action,
    }
}

fn entries(menu: Menu, word_wrap: bool) -> Vec<Entry> {
    match menu {
        Menu::File => vec![
            item("New File", "note_add", Some(SC_NEW), Action::NewFile),
            item("Open File…", "file_open", Some(SC_OPEN), Action::OpenFile),
            item("Open Folder…", "folder_open", Some(SC_OPEN_FOLDER), Action::OpenFolder),
            Entry::Separator,
            item("Save", "save", Some(SC_SAVE), Action::Save),
            item("Save As…", "save_as", Some(SC_SAVE_AS), Action::SaveAs),
            Entry::Separator,
            item("Close File", "close", Some(SC_CLOSE), Action::CloseTab),
            Entry::Separator,
            item("Settings…", "settings", Some(SC_SETTINGS), Action::Settings),
            item("Quit", "exit_to_app", Some(SC_QUIT), Action::Quit),
        ],
        Menu::Edit => vec![
            item(
                "Undo",
                "undo",
                Some(KeyboardShortcut::new(CMD, Key::Z)),
                Action::Edit(EditCommand::Undo),
            ),
            item(
                "Redo",
                "redo",
                Some(KeyboardShortcut::new(CMD, Key::Y)),
                Action::Edit(EditCommand::Redo),
            ),
            Entry::Separator,
            item(
                "Cut",
                "content_cut",
                Some(KeyboardShortcut::new(CMD, Key::X)),
                Action::Edit(EditCommand::Cut),
            ),
            item(
                "Copy",
                "content_copy",
                Some(KeyboardShortcut::new(CMD, Key::C)),
                Action::Edit(EditCommand::Copy),
            ),
            item(
                "Paste",
                "content_paste",
                Some(KeyboardShortcut::new(CMD, Key::V)),
                Action::Edit(EditCommand::Paste),
            ),
            Entry::Separator,
            item(
                "Select All",
                "select_all",
                Some(KeyboardShortcut::new(CMD, Key::A)),
                Action::Edit(EditCommand::SelectAll),
            ),
            Entry::Separator,
            item("Add Cursor Above", "keyboard_arrow_up", Some(SC_CURSOR_UP), Action::Edit(EditCommand::AddCursorAbove)),
            item("Add Cursor Below", "keyboard_arrow_down", Some(SC_CURSOR_DOWN), Action::Edit(EditCommand::AddCursorBelow)),
            item(
                if word_wrap { "Word Wrap: On" } else { "Word Wrap: Off" },
                "wrap_text",
                Some(SC_WRAP),
                Action::ToggleWordWrap,
            ),
            item("Markdown Preview", "visibility", Some(SC_PREVIEW), Action::PreviewMarkdown),
            item("Export Markdown as HTML", "html", None, Action::ExportHtml),
            item("Split Live Preview", "vertical_split", Some(SC_LIVE_PREVIEW), Action::LivePreview),
            Entry::Separator,
            item("Go to Line…", "arrow_forward", Some(SC_GOTO_LINE), Action::GoToLineDialog),
            item("Go to Symbol…", "data_object", Some(SC_GOTO_SYMBOL), Action::GoToSymbol),
            item("Format Document", "format_align_left", Some(SC_FORMAT), Action::FormatDocument),
            item("Reopen Closed Tab", "restore_page", Some(SC_REOPEN_TAB), Action::ReopenClosedTab),
            item("Pin / Unpin Tab", "push_pin", None, Action::PinTab),
            Entry::Separator,
            item("Find…", "search", Some(SC_FIND), Action::Find),
            item("Replace…", "find_replace", Some(SC_REPLACE), Action::Replace),
            item("Find in Files", "manage_search", Some(SC_FIND_FILES), Action::FindInFiles),
        ],
        Menu::Run => vec![
            item("Run", "play_arrow", Some(SC_RUN), Action::Run),
            item("Stop", "stop", Some(SC_STOP), Action::StopRun),
            Entry::Separator,
            item("New Terminal", "terminal", Some(SC_TERMINAL), Action::ToggleTerminal),
        ],
        Menu::Help => vec![
            item("Command Palette…", "terminal", Some(SC_PALETTE), Action::Palette),
            item("Keyboard Shortcuts", "keyboard", None, Action::Shortcuts),
            item("About Kiria", "info", None, Action::About),
        ],
    }
}

/// Draws the bar's contents. `open_menu` is the menu that is currently open.
pub fn show(
    ui: &mut egui::Ui,
    open_menu: &mut Option<Menu>,
    search: &mut SearchState,
    dark: bool,
    word_wrap: bool,
    actions: &mut Vec<Action>,
) {
    let ctx = ui.ctx().clone();
    let mut anchors: Vec<(Menu, Rect)> = Vec::new();

    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;

        // Logo + name. The logo is assets/logo.svg, compiled into the binary.
        ui.add(
            egui::Image::new(egui::include_image!("../assets/logo.svg"))
                .fit_to_exact_size(vec2(28.0, 28.0)),
        );
        ui.add_space(2.0);
        ui.label(
            RichText::new("Kiria")
                .strong()
                .size(17.0)
                .color(theme::color(&ctx, ColorRole::Primary)),
        );
        ui.add_space(14.0);

        for (menu, label) in [
            (Menu::File, "File"),
            (Menu::Edit, "Edit"),
            (Menu::Run, "Run"),
            (Menu::Help, "Help"),
        ] {
            let resp = ui.add(MaterialButton::text(label));
            if resp.clicked() {
                *open_menu = if *open_menu == Some(menu) { None } else { Some(menu) };
            } else if resp.hovered() && open_menu.is_some() && *open_menu != Some(menu) {
                // While one menu is open, hovering a neighbour switches to it.
                *open_menu = Some(menu);
            }
            if *open_menu == Some(menu) {
                anchors.push((menu, resp.rect));
            }
        }

        // Right side: theme toggle, then the search field.
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .add(icon_button_standard("settings"))
                .on_hover_text("Settings")
                .clicked()
            {
                actions.push(Action::Settings);
            }
            let icon = if dark { "light_mode" } else { "dark_mode" };
            if ui
                .add(icon_button_standard(icon))
                .on_hover_text(if dark { "Light theme" } else { "Dark theme" })
                .clicked()
            {
                actions.push(Action::ToggleTheme);
            }

            let files: Vec<Suggestion> = search
                .file_hits()
                .iter()
                .map(|h| {
                    Suggestion::new(h.title.clone())
                        .supporting_text(h.detail.clone())
                        .icon("description")
                })
                .collect();
            let matches: Vec<Suggestion> = search
                .content_hits()
                .iter()
                .map(|h| {
                    Suggestion::new(h.title.clone())
                        .supporting_text(h.detail.clone())
                        .icon("find_in_page")
                })
                .collect();
            let empty = if search.query.trim().is_empty() {
                "Type to search file names and open files. Enter searches the whole folder."
            } else {
                "No results. Press Enter to search every file in the folder."
            };

            let out = MaterialSearch::new(SEARCH_ID, &mut search.query)
                .placeholder("Search files  (Ctrl+Shift+F)")
                .mode(SearchViewMode::Docked)
                .height(36.0)
                .width(380.0)
                .section("Files", files)
                .section("Matches", matches)
                .empty_text(empty)
                .show(ui);

            if let Some(i) = out.selected {
                actions.push(Action::OpenHit(i));
            } else if out.submitted.is_some() {
                actions.push(Action::SearchProject);
            }
        });
    });

    // Menu popups (drawn after the bar so they float above it).
    for (menu, rect) in anchors {
        let spec = entries(menu, word_wrap);
        let mut open = true;
        let mut m = MaterialMenu::new(egui::Id::unique(("hac_menu", menu as u8)), &mut open)
            .anchor_rect(rect);
        for e in &spec {
            m = match e {
                Entry::Separator => m.divider(),
                Entry::Item {
                    label,
                    icon,
                    shortcut,
                    ..
                } => {
                    let mut it = menu_item(label.clone()).leading_icon(*icon);
                    if let Some(sc) = shortcut {
                        it = it.trailing_text(ctx.format_shortcut(sc));
                    }
                    m.item(it)
                }
            };
        }
        let resp = m.show(&ctx);
        if let Some(idx) = resp.activated {
            if let Some(Entry::Item { action, .. }) = spec.get(idx) {
                actions.push(*action);
            }
            *open_menu = None;
        } else if !open {
            *open_menu = None;
        }
    }
}

/// Panel frame for the top bar.
pub fn frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::new()
        .fill(theme::color(ctx, ColorRole::SurfaceContainer))
        .inner_margin(Margin::symmetric(10, 6))
}

/// Parses "Ctrl+Shift+K", "F5", "Alt+Z", "Cmd+,"... Case-insensitive.
pub fn parse_shortcut(text: &str) -> Option<KeyboardShortcut> {
    let mut mods = Modifiers::NONE;
    let mut key = None;
    for part in text.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_lowercase().as_str() {
            "ctrl" | "control" | "cmd" | "command" | "mod" => mods.command = true,
            "shift" => mods.shift = true,
            "alt" | "option" | "opt" => mods.alt = true,
            other => {
                let name = match other {
                    "up" => "ArrowUp",
                    "down" => "ArrowDown",
                    "left" => "ArrowLeft",
                    "right" => "ArrowRight",
                    "esc" => "Escape",
                    "del" => "Delete",
                    "ins" => "Insert",
                    "`" | "backtick" => "Backtick",
                    "," => "Comma",
                    "." => "Period",
                    "/" => "Slash",
                    "-" => "Minus",
                    "=" => "Equals",
                    ";" => "Semicolon",
                    _ => part,
                };
                key = Key::from_name(name).or_else(|| Key::from_name(&name.to_uppercase()));
                key?;
            }
        }
    }
    key.map(|k| KeyboardShortcut::new(mods, k))
}

#[cfg(test)]
mod keybinding_tests {
    use super::*;

    #[test]
    fn parses_common_forms() {
        assert_eq!(parse_shortcut("F5"), Some(KeyboardShortcut::new(Modifiers::NONE, Key::F5)));
        assert_eq!(parse_shortcut("ctrl+shift+k"), Some(KeyboardShortcut::new(CMD_SHIFT, Key::K)));
        assert_eq!(parse_shortcut("Ctrl + Alt + Up").map(|s| (s.modifiers.command, s.modifiers.alt, s.logical_key)), Some((true, true, Key::ArrowUp)));
        assert_eq!(parse_shortcut("Ctrl+`"), Some(KeyboardShortcut::new(CMD, Key::Backtick)));
        assert!(parse_shortcut("Ctrl+Banana").is_none());
        assert!(parse_shortcut("Ctrl+").is_none());
    }
}
