use std::path::Path;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, vec2, Align, Align2, Color32, FontId, Id, Layout, Margin, Order, Rect, RichText, Sense,
    UiBuilder,
};
use egui_material3::{
    dialog::DialogCloseReason, icon_button_standard, material_symbol::material_symbol_text,
    ColorRole, MaterialButton, MaterialDialog, MaterialTreeView,
};

use crate::docs::{Doc, Jump};
use crate::editor::{self, EditCommand};
use crate::explorer::Explorer;
use crate::search::{SearchState, Target};
use crate::theme;
use crate::topbar::{self, Action, Menu};

enum Dialog {
    About,
    Shortcuts,
    ConfirmClose(u64),
    ConfirmQuit,
}

pub struct App {
    dark: bool,
    explorer: Explorer,
    docs: Vec<Doc>,
    active: usize,
    next_doc_id: u64,
    untitled_counter: u32,
    search: SearchState,
    open_menu: Option<Menu>,
    pending_cmd: Option<EditCommand>,
    focus_editor: bool,
    toast: Option<(String, Instant)>,
    dialog: Option<Dialog>,
    allow_quit: bool,
    last_title: String,
}

impl App {
    pub fn new() -> Self {
        let mut app = Self {
            dark: true,
            explorer: Explorer::empty(),
            docs: Vec::new(),
            active: 0,
            next_doc_id: 1,
            untitled_counter: 0,
            search: SearchState::default(),
            open_menu: None,
            pending_cmd: None,
            focus_editor: true,
            toast: None,
            dialog: None,
            allow_quit: false,
            last_title: String::new(),
        };
        app.new_file();
        app
    }

    pub fn open_arg(&mut self, path: &Path) {
        if path.is_dir() {
            self.explorer.open_folder(path);
        } else if path.is_file() {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                self.explorer.open_folder(parent);
            }
            self.open_path(path);
        }
    }

    // docs
    fn alloc_id(&mut self) -> u64 {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        id
    }

    fn say(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn new_file(&mut self) {
        self.untitled_counter += 1;
        let id = self.alloc_id();
        self.docs.push(Doc::untitled(id, self.untitled_counter));
        self.activate(self.docs.len() - 1);
    }

    fn activate(&mut self, index: usize) {
        if index < self.docs.len() {
            self.active = index;
            self.focus_editor = true;
            let path = self.docs[index].path.clone();
            self.explorer.reveal(path.as_deref());
        }
    }

    fn open_path(&mut self, path: &Path) {
        if let Some(i) = self
            .docs
            .iter()
            .position(|d| d.path.as_deref() == Some(path))
        {
            self.activate(i);
            return;
        }
        let id = self.alloc_id();
        match Doc::open(id, path) {
            Ok(doc) => {
                if self.docs.len() == 1
                    && self.docs[0].path.is_none()
                    && !self.docs[0].dirty
                    && self.docs[0].text.is_empty()
                {
                    self.docs.clear();
                }
                self.docs.push(doc);
                self.activate(self.docs.len() - 1);
            }
            Err(e) => self.say(format!("Could not open {}: {e}", display_name(path))),
        }
    }

    fn save_doc(&mut self, index: usize) -> bool {
        let Some(path) = self.docs.get(index).and_then(|d| d.path.clone()) else {
            return self.save_doc_as(index);
        };
        let result = self.docs[index].save_to(&path);
        match result {
            Ok(()) => {
                let name = self.docs[index].name();
                self.say(format!("Saved {name}"));
                true
            }
            Err(e) => {
                self.say(format!("Could not save: {e}"));
                false
            }
        }
    }

    fn save_doc_as(&mut self, index: usize) -> bool {
        let Some(doc) = self.docs.get(index) else {
            return false;
        };
        let mut dialog = rfd::FileDialog::new().set_file_name(doc.name());
        if let Some(dir) = doc
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.explorer.root.clone())
        {
            dialog = dialog.set_directory(dir);
        }
        let Some(path) = dialog.save_file() else {
            return false;
        };
        match self.docs[index].save_to(&path) {
            Ok(()) => {
                self.say(format!("Saved {}", display_name(&path)));
                if self
                    .explorer
                    .root
                    .as_deref()
                    .is_some_and(|r| path.starts_with(r))
                {
                    self.explorer.refresh();
                }
                if index == self.active {
                    self.explorer.reveal(Some(&path));
                }
                true
            }
            Err(e) => {
                self.say(format!("Could not save: {e}"));
                false
            }
        }
    }

    fn close_doc(&mut self, index: usize) {
        if index >= self.docs.len() {
            return;
        }
        self.docs.remove(index);
        if self.docs.is_empty() {
            self.active = 0;
            self.explorer.reveal(None);
        } else {
            let next = if index < self.active || self.active >= self.docs.len() {
                self.active.saturating_sub(1).min(self.docs.len() - 1)
            } else {
                self.active
            };
            self.activate(next);
        }
    }

    fn request_close(&mut self, index: usize) {
        match self.docs.get(index) {
            Some(d) if d.dirty => self.dialog = Some(Dialog::ConfirmClose(d.id)),
            Some(_) => self.close_doc(index),
            None => {}
        }
    }

    fn has_unsaved(&self) -> bool {
        self.docs.iter().any(|d| d.dirty)
    }

    // actions
    fn handle(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::NewFile => self.new_file(),
            Action::OpenFile => {
                let mut dialog = rfd::FileDialog::new();
                if let Some(root) = &self.explorer.root {
                    dialog = dialog.set_directory(root);
                }
                if let Some(paths) = dialog.pick_files() {
                    for p in paths {
                        self.open_path(&p);
                    }
                }
            }
            Action::OpenFolder => {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.explorer.open_folder(&dir);
                    let active = self.docs.get(self.active).and_then(|d| d.path.clone());
                    self.explorer.reveal(active.as_deref());
                    self.search = SearchState::default();
                }
            }
            Action::Save => {
                if !self.docs.is_empty() {
                    self.save_doc(self.active);
                }
            }
            Action::SaveAs => {
                if !self.docs.is_empty() {
                    self.save_doc_as(self.active);
                }
            }
            Action::CloseTab => {
                if !self.docs.is_empty() {
                    self.request_close(self.active);
                }
            }
            Action::Quit => {
                if self.has_unsaved() && !self.allow_quit {
                    self.dialog = Some(Dialog::ConfirmQuit);
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Action::Edit(cmd) => {
                if !self.docs.is_empty() {
                    self.pending_cmd = Some(cmd);
                }
            }
            Action::Find => egui_material3::search::set_expanded(ctx, topbar::SEARCH_ID, true),
            Action::ToggleTheme => {
                self.dark = !self.dark;
                theme::apply(ctx, self.dark);
            }
            Action::About => self.dialog = Some(Dialog::About),
            Action::Shortcuts => self.dialog = Some(Dialog::Shortcuts),
            Action::SearchProject => self.search.search_project(&self.explorer, &self.docs),
            Action::OpenHit(i) => {
                let Some(hit) = self.search.hit(i).cloned() else {
                    return;
                };
                match &hit.target {
                    Target::Path(p) => self.open_path(p),
                    Target::Doc(id) => {
                        if let Some(idx) = self.docs.iter().position(|d| d.id == *id) {
                            self.activate(idx);
                        }
                    }
                }
                if let (Some((line, start, len)), Some(doc)) =
                    (hit.at, self.docs.get_mut(self.active))
                {
                    let from = editor::line_start_char(&doc.text, line) + start;
                    doc.jump = Some(Jump {
                        start: from,
                        end: from + len,
                    });
                }
                self.search.restore_query();
            }
        }
    }

    fn shortcuts(&self, ctx: &egui::Context) -> Vec<Action> {
        let table = [
            (topbar::SC_SAVE_AS, Action::SaveAs),
            (topbar::SC_OPEN_FOLDER, Action::OpenFolder),
            (topbar::SC_SAVE, Action::Save),
            (topbar::SC_NEW, Action::NewFile),
            (topbar::SC_OPEN, Action::OpenFile),
            (topbar::SC_CLOSE, Action::CloseTab),
            (topbar::SC_QUIT, Action::Quit),
            (topbar::SC_FIND, Action::Find),
        ];
        let mut out = Vec::new();
        ctx.input_mut(|i| {
            for (sc, action) in table {
                if i.consume_shortcut(&sc) {
                    out.push(action);
                }
            }
        });
        out
    }

    // sub-views
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut actions: Vec<Action> = Vec::new();

        ui.add_space(6.0);
        let header_w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(header_w, 36.0), Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(8.0);
            ui.label(
                RichText::new("EXPLORER")
                    .size(11.5)
                    .strong()
                    .color(theme::color(&ctx, ColorRole::OnSurfaceVariant)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(icon_button_standard("folder_open"))
                    .on_hover_text("Open Folder…")
                    .clicked()
                {
                    actions.push(Action::OpenFolder);
                }
                if self.explorer.root.is_some()
                    && ui
                        .add(icon_button_standard("refresh"))
                        .on_hover_text("Refresh")
                        .clicked()
                {
                    self.explorer.refresh();
                }
            });
        });
        ui.add_space(2.0);

        if self.explorer.root.is_none() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("No folder opened")
                        .color(theme::color(&ctx, ColorRole::OnSurfaceVariant)),
                );
                ui.add_space(10.0);
                if ui
                    .add(MaterialButton::filled_tonal("Open Folder").leading_icon("folder_open"))
                    .clicked()
                {
                    actions.push(Action::OpenFolder);
                }
            });
        } else {
            let current = self.docs.get(self.active).and_then(|d| d.path.clone());
            egui::ScrollArea::vertical()
                .id_salt("explorer_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        MaterialTreeView::new(&self.explorer.items, &mut self.explorer.state)
                            .item_height(28.0)
                            .indent_width(14.0)
                            .id_salt("explorer_tree"),
                    );
                });
            if let Some(clicked) = self.explorer.clicked_file(current.as_deref()) {
                self.open_path(&clicked);
            } else {
                let active = self.docs.get(self.active).and_then(|d| d.path.clone());
                self.explorer.select_only(active.as_deref());
            }
        }

        for a in actions {
            self.handle(&ctx, a);
        }
    }

    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let strip_h = 36.0;
        let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), strip_h), Sense::hover());
        let c = |role| theme::color(&ctx, role);
        ui.painter()
            .rect_filled(strip, 0.0, c(ColorRole::SurfaceContainer));
        ui.painter().line_segment(
            [strip.left_bottom(), strip.right_bottom()],
            egui::Stroke::new(1.0, c(ColorRole::OutlineVariant)),
        );

        let font = FontId::proportional(13.5);
        let icon_font = FontId::proportional(16.0);
        let n = self.docs.len().max(1) as f32;
        let max_each = (strip.width() / n).min(220.0);

        let mut select = None;
        let mut close = None;
        let mut x = strip.left();
        for (i, doc) in self.docs.iter().enumerate() {
            let label = doc.name();
            let galley = ui
                .painter()
                .layout_no_wrap(label.clone(), font.clone(), Color32::WHITE);
            let natural = galley.size().x + 12.0 + 12.0 + 26.0;
            let w = natural.min(max_each);
            let rect = Rect::from_min_size(egui::pos2(x, strip.top()), vec2(w, strip_h));
            x += w;

            let active = i == self.active;
            let id = Id::unique(("hac_tab", doc.id));
            let tab = ui.interact(rect, id, Sense::click());
            let close_rect = Rect::from_center_size(
                egui::pos2(rect.right() - 16.0, rect.center().y),
                vec2(22.0, 22.0),
            );
            let close_resp = ui.interact(close_rect, id.with("close"), Sense::click());

            let painter = ui.painter();
            if active {
                painter.rect_filled(rect, 0.0, c(ColorRole::SurfaceContainerLowest));
                painter.rect_filled(
                    Rect::from_min_size(rect.min, vec2(rect.width(), 2.0)),
                    0.0,
                    c(ColorRole::Primary),
                );
            } else if tab.hovered() {
                painter.rect_filled(rect, 0.0, c(ColorRole::SurfaceContainerHigh));
            }

            let text_color = if active {
                c(ColorRole::OnSurface)
            } else {
                c(ColorRole::OnSurfaceVariant)
            };
            let text_clip = Rect::from_min_max(
                egui::pos2(rect.left() + 12.0, rect.top()),
                egui::pos2(rect.right() - 28.0, rect.bottom()),
            );
            painter.with_clip_rect(text_clip).text(
                egui::pos2(rect.left() + 12.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                font.clone(),
                text_color,
            );

            let show_x = tab.hovered() || close_resp.hovered() || active;
            if doc.dirty && !(tab.hovered() || close_resp.hovered()) {
                painter.circle_filled(close_rect.center(), 4.0, c(ColorRole::Primary));
            } else if show_x {
                if close_resp.hovered() {
                    painter.rect_filled(
                        close_rect,
                        11.0,
                        c(ColorRole::OnSurface).gamma_multiply(0.12),
                    );
                }
                painter.text(
                    close_rect.center(),
                    Align2::CENTER_CENTER,
                    material_symbol_text("close"),
                    icon_font.clone(),
                    text_color,
                );
            }

            if close_resp.clicked() || tab.middle_clicked() {
                close = Some(i);
            } else if tab.clicked() {
                select = Some(i);
            }
        }

        if let Some(i) = close {
            self.request_close(i);
        } else if let Some(i) = select {
            self.activate(i);
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui) -> Vec<Action> {
        let ctx = ui.ctx().clone();
        let mut actions = Vec::new();
        let rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(
            rect,
            0.0,
            theme::color(&ctx, ColorRole::SurfaceContainerLowest),
        );
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((rect.height() * 0.28).max(20.0));
                ui.add(
                    egui::Image::new(egui::include_image!("../assets/logo.svg"))
                        .fit_to_exact_size(vec2(88.0, 88.0)),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Kiria")
                        .size(30.0)
                        .strong()
                        .color(theme::color(&ctx, ColorRole::Primary)),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    let total = 330.0;
                    ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
                    if ui
                        .add(MaterialButton::filled("New File").leading_icon("note_add"))
                        .clicked()
                    {
                        actions.push(Action::NewFile);
                    }
                    if ui
                        .add(MaterialButton::filled_tonal("Open Folder").leading_icon("folder_open"))
                        .clicked()
                    {
                        actions.push(Action::OpenFolder);
                    }
                });
            });
        });
        actions
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &self.dialog else { return };
        let mut open = true;
        match dialog {
            Dialog::About => {
                let r = MaterialDialog::new(Id::unique("dlg_about"), "About Kiria", &mut open)
                    .icon("info")
                    .supporting_text(format!(
                        "Kiria {}\nA small code editor built with Rust, egui and Material 3.",
                        env!("CARGO_PKG_VERSION")
                    ))
                    .text_action("Close", || {})
                    .show(ctx);
                if r.closed() {
                    self.dialog = None;
                }
            }
            Dialog::Shortcuts => {
                let rows: Vec<(&str, egui::KeyboardShortcut)> = vec![
                    ("New file", topbar::SC_NEW),
                    ("Open file", topbar::SC_OPEN),
                    ("Open folder", topbar::SC_OPEN_FOLDER),
                    ("Save", topbar::SC_SAVE),
                    ("Save as", topbar::SC_SAVE_AS),
                    ("Close file", topbar::SC_CLOSE),
                    ("Search", topbar::SC_FIND),
                    ("Quit", topbar::SC_QUIT),
                ];
                let r = MaterialDialog::new(Id::unique("dlg_keys"), "Keyboard shortcuts", &mut open)
                    .icon("keyboard")
                    .content(|ui, _| {
                        egui::Grid::new("shortcut_grid")
                            .num_columns(2)
                            .spacing([28.0, 6.0])
                            .show(ui, |ui| {
                                for (name, sc) in &rows {
                                    ui.label(*name);
                                    ui.label(RichText::new(ui.ctx().format_shortcut(sc)).strong());
                                    ui.end_row();
                                }
                            });
                    })
                    .text_action("Close", || {})
                    .show(ctx);
                if r.closed() {
                    self.dialog = None;
                }
            }
            Dialog::ConfirmClose(doc_id) => {
                let doc_id = *doc_id;
                let name = self
                    .docs
                    .iter()
                    .find(|d| d.id == doc_id)
                    .map(|d| d.name())
                    .unwrap_or_default();
                let r = MaterialDialog::new(Id::unique("dlg_close"), "Unsaved changes", &mut open)
                    .supporting_text(format!("“{name}” has changes that are not saved."))
                    .text_action("Cancel", || {})
                    .destructive_action("Discard", || {})
                    .filled_action("Save", || {})
                    .show(ctx);
                if let Some(reason) = r.close_reason {
                    self.dialog = None;
                    let idx = self.docs.iter().position(|d| d.id == doc_id);
                    match (reason, idx) {
                        (DialogCloseReason::Action(1), Some(i)) => self.close_doc(i),
                        (DialogCloseReason::Action(2), Some(i)) => {
                            if self.save_doc(i) {
                                self.close_doc(i);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Dialog::ConfirmQuit => {
                let count = self.docs.iter().filter(|d| d.dirty).count();
                let r = MaterialDialog::new(Id::unique("dlg_quit"), "Quit Kiria?", &mut open)
                    .supporting_text(format!(
                        "{count} file{} ha{} unsaved changes that will be lost.",
                        if count == 1 { "" } else { "s" },
                        if count == 1 { "s" } else { "ve" },
                    ))
                    .text_action("Cancel", || {})
                    .destructive_action("Quit without saving", || {})
                    .show(ctx);
                if let Some(reason) = r.close_reason {
                    self.dialog = None;
                    if reason == DialogCloseReason::Action(1) {
                        self.allow_quit = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }
    }

    fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some((msg, since)) = &self.toast else { return };
        let age = since.elapsed();
        if age > Duration::from_millis(3200) {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        egui::Area::new(Id::unique("hac_toast"))
            .order(Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -28.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::color(ctx, ColorRole::InverseSurface))
                    .corner_radius(8)
                    .inner_margin(Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(msg.as_str())
                                .color(theme::color(ctx, ColorRole::InverseOnSurface)),
                        );
                    });
            });
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if ctx.input(|i| i.viewport().close_requested()) && self.has_unsaved() && !self.allow_quit
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::ConfirmQuit);
        }
        
        let title = match self.docs.get(self.active) {
            Some(d) => format!("{}{} — Kiria", if d.dirty { "● " } else { "" }, d.name()),
            None => "Kiria".to_owned(),
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }

        let mut actions: Vec<Action> = Vec::new();
        if self.dialog.is_none() {
            actions.extend(self.shortcuts(&ctx));
        }

        self.search.refresh(&self.explorer, &self.docs);
        egui::Panel::top("hac_topbar")
            .frame(topbar::frame(&ctx))
            .show(ui, |ui| {
                topbar::show(ui, &mut self.open_menu, &mut self.search, self.dark, &mut actions);
            });
        for a in actions {
            self.handle(&ctx, a);
        }

        egui::Panel::left("hac_explorer")
            .resizable(true)
            .default_size(270.0)
            .size_range(170.0..=560.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::color(&ctx, ColorRole::SurfaceContainerLow))
                    .inner_margin(Margin::symmetric(4, 0)),
            )
            .show(ui, |ui| self.sidebar(ui));

        let mut late: Vec<Action> = Vec::new();
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if self.docs.is_empty() {
                late = self.welcome(ui);
                return;
            }
            self.tab_strip(ui);
            let cmd = self.pending_cmd.take();
            let focus = std::mem::take(&mut self.focus_editor);
            if let Some(doc) = self.docs.get_mut(self.active) {
                let out = editor::show(ui, doc, cmd, focus);
                if out.changed {
                    doc.dirty = true;
                }
            }
        });
        for a in late {
            self.handle(&ctx, a);
        }

        self.dialogs(&ctx);
        self.toast_ui(&ctx);
    }
}
