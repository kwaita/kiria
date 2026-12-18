//! The Source Control tab: background state (so git never blocks the UI) and
//! the panel itself. The actual git work lives in `git.rs`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Align, Align2, Color32, FontId, Id, Key, Layout, Modifiers, RichText, Sense};
use egui_material3::{material_symbol::material_symbol_text, ColorRole, MaterialButton};

use crate::git::{Change, ChangeKind, Snapshot};
use crate::theme;

const GREEN: Color32 = Color32::from_rgb(0x4C, 0xAF, 0x50);
const ORANGE: Color32 = Color32::from_rgb(0xF0, 0xA0, 0x30);
const RED: Color32 = Color32::from_rgb(0xE5, 0x39, 0x35);

/// What the panel asks the app to do.
#[derive(Clone, Debug)]
pub enum GitAct {
    Open(PathBuf),
    Resolve(Change),
    DiscardFile(Change),
    DiscardAll,
    /// Show the diff of a changed file.
    Diff(Change),
    /// Show a commit.
    OpenCommit(crate::git::Commit),
    Stage(Change),
    Unstage(Change),
    StageAll,
    UnstageAll,
    SwitchBranch(String),
    NewBranch,
    Commit,
    CommitPush,
    Push,
    Pull,
    Fetch,
    Undo,
    Init,
    Refresh,
}

/// Files whose on-disk content may have changed behind the editor's back.
pub enum Touched {
    Nothing,
    /// These files were reset to HEAD / deleted: reload them, dropping edits.
    Discarded(Vec<PathBuf>),
    /// Everything was reset to HEAD.
    DiscardedAll,
    /// Files may have changed on disk (pull): reload the ones with no unsaved edits.
    External,
}

pub struct OpDone {
    pub result: Result<String, String>,
    pub touched: Touched,
    /// Clear the commit message box on success.
    pub clear_message: bool,
}

pub struct GitState {
    pub snap: Snapshot,
    /// A snapshot has arrived at least once for the current folder.
    pub loaded: bool,
    pub message: String,
    pub expanded: bool,
    /// Label of the running operation ("Pushing…").
    pub busy: Option<&'static str>,
    dir: Option<PathBuf>,
    refresh_rx: Option<Receiver<(PathBuf, Snapshot)>>,
    op_rx: Option<Receiver<OpDone>>,
    last_refresh: Instant,
    force: bool,
}

impl Default for GitState {
    fn default() -> Self {
        Self::new()
    }
}

impl GitState {
    pub fn new() -> Self {
        Self {
            snap: Snapshot::default(),
            loaded: false,
            message: String::new(),
            expanded: false,
            busy: None,
            dir: None,
            refresh_rx: None,
            op_rx: None,
            last_refresh: Instant::now(),
            force: true,
        }
    }

    /// Ask for a refresh as soon as possible (after a save, an operation, ...).
    pub fn poke(&mut self) {
        self.force = true;
    }

    pub fn root(&self) -> Option<&Path> {
        self.snap.root.as_deref()
    }

    /// Starts a refresh when one is due. Returns nothing; results arrive via `poll`.
    pub fn maybe_refresh(
        &mut self,
        ctx: &egui::Context,
        dir: Option<PathBuf>,
        docs: Vec<PathBuf>,
        interval: Duration,
        history: usize,
    ) {
        if self.dir != dir {
            self.dir = dir.clone();
            self.snap = Snapshot::default();
            self.loaded = false;
            self.force = true;
        }
        let Some(dir) = dir else { return };
        if self.refresh_rx.is_some() || self.op_rx.is_some() {
            return;
        }
        if !self.force && self.last_refresh.elapsed() < interval {
            return;
        }
        self.force = false;
        self.last_refresh = Instant::now();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let snap = crate::git::snapshot(&dir, &docs, history);
            let _ = tx.send((dir, snap));
            ctx.request_repaint();
        });
        self.refresh_rx = Some(rx);
    }

    /// Takes a finished refresh / operation, if any.
    pub fn poll(&mut self) -> (Option<Snapshot>, Option<OpDone>) {
        let mut snap = None;
        let mut done = None;
        if let Some(rx) = &self.refresh_rx {
            if let Ok((dir, s)) = rx.try_recv() {
                self.refresh_rx = None;
                // Ignore a result for a folder that is no longer open.
                if self.dir.as_deref() == Some(dir.as_path()) {
                    self.snap = s.clone();
                    self.loaded = true;
                    snap = Some(s);
                }
            }
        }
        if let Some(rx) = &self.op_rx {
            if let Ok(d) = rx.try_recv() {
                self.op_rx = None;
                self.busy = None;
                if d.clear_message {
                    self.message.clear();
                }
                self.force = true;
                done = Some(d);
            }
        }
        (snap, done)
    }

    /// Runs `f` on a worker thread. Refused while another operation runs.
    pub fn start_op(
        &mut self,
        ctx: &egui::Context,
        label: &'static str,
        f: impl FnOnce() -> OpDone + Send + 'static,
    ) -> bool {
        if self.busy.is_some() {
            return false;
        }
        self.busy = Some(label);
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
        self.op_rx = Some(rx);
        true
    }

    pub fn can_commit(&self) -> bool {
        self.busy.is_none() && !self.message.trim().is_empty() && !self.snap.changes.is_empty()
    }
}

// ------------------------------------------------------------------------ UI

fn kind_color(k: ChangeKind) -> Color32 {
    match k {
        ChangeKind::Modified => crate::explorer::AMBER,
        ChangeKind::Added | ChangeKind::Untracked => GREEN,
        ChangeKind::Deleted | ChangeKind::Conflict => RED,
    }
}

fn centered_note(ui: &mut egui::Ui, icon: &str, title: &str, body: &str) {
    let muted = theme::color(ui.ctx(), ColorRole::OnSurfaceVariant);
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(material_symbol_text(icon)).size(38.0).color(muted));
        ui.add_space(6.0);
        ui.label(RichText::new(title).size(15.5).strong());
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new(body).size(12.5).color(muted));
    });
    ui.add_space(10.0);
}

fn icon_btn(ui: &mut egui::Ui, icon: &str, tip: &str, enabled: bool) -> bool {
    let ctx = ui.ctx().clone();
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, 13.0, theme::color(&ctx, ColorRole::OnSurface).gamma_multiply(0.12));
    }
    let col = theme::color(&ctx, ColorRole::OnSurfaceVariant);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        material_symbol_text(icon),
        FontId::proportional(18.0),
        if enabled { col } else { col.gamma_multiply(0.4) },
    );
    enabled && resp.on_hover_text(tip).clicked()
}

fn menu_row(ui: &mut egui::Ui, icon: &str, label: &str, detail: &str, enabled: bool) -> bool {
    let ctx = ui.ctx().clone();
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    let on = theme::color(&ctx, ColorRole::OnSurface);
    let col = if enabled { on } else { on.gamma_multiply(0.38) };
    if enabled && resp.hovered() {
        ui.painter()
            .rect_filled(rect, 8.0, theme::color(&ctx, ColorRole::SurfaceContainerHighest));
    }
    ui.painter().text(
        rect.left_center() + vec2(10.0, 0.0),
        Align2::LEFT_CENTER,
        material_symbol_text(icon),
        FontId::proportional(17.0),
        col,
    );
    ui.painter().text(
        rect.left_center() + vec2(36.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.5),
        col,
    );
    if !detail.is_empty() {
        ui.painter().text(
            rect.right_center() - vec2(10.0, 0.0),
            Align2::RIGHT_CENTER,
            detail,
            FontId::proportional(12.0),
            theme::color(&ctx, ColorRole::OnSurfaceVariant),
        );
    }
    enabled && resp.clicked()
}

/// Draws the Source Control panel. `has_dir` says whether a folder is open.
pub fn ui(ui: &mut egui::Ui, g: &mut GitState, has_dir: bool) -> Vec<GitAct> {
    let ctx = ui.ctx().clone();
    let c = |r| theme::color(&ctx, r);
    let muted = c(ColorRole::OnSurfaceVariant);
    let mut acts: Vec<GitAct> = Vec::new();

    if !has_dir {
        centered_note(ui, "fork_right", "Source Control", "Open a folder to see its Git changes.");
        return acts;
    }
    if g.snap.git_missing {
        centered_note(
            ui,
            "error",
            "Git not found",
            "Kiria uses the git command line tool. Install Git and make sure it is on your PATH.",
        );
        return acts;
    }
    let Some(root) = g.snap.root.clone() else {
        if !g.loaded {
            centered_note(ui, "fork_right", "Source Control", "Looking for a repository…");
        } else {
            centered_note(ui, "fork_right", "Not a Git repository", "This folder is not tracked by Git yet.");
            ui.vertical_centered(|ui| {
                if ui
                    .add(MaterialButton::filled_tonal("Initialize Repository").leading_icon("add"))
                    .clicked()
                {
                    acts.push(GitAct::Init);
                }
            });
        }
        return acts;
    };

    let w = ui.available_width();

    // ---- branch row
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.label(RichText::new(material_symbol_text("fork_right")).size(17.0).color(c(ColorRole::Primary)));
        ui.label(RichText::new(&g.snap.branch).strong().size(13.5));
        if g.snap.ahead > 0 {
            ui.label(RichText::new(format!("↑{}", g.snap.ahead)).size(12.5).color(muted));
        }
        if g.snap.behind > 0 {
            ui.label(RichText::new(format!("↓{}", g.snap.behind)).size(12.5).color(muted));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(label) = g.busy {
                ui.label(RichText::new(label).size(12.0).color(muted));
                ui.add(egui::Spinner::new().size(14.0));
            } else if icon_btn(ui, "refresh", "Refresh", true) {
                acts.push(GitAct::Refresh);
            }
        });
    });
    ui.add_space(4.0);

    // ---- commit message + split button
    let msg_id = Id::unique("kiria_commit_msg");
    let msg_focus = ui.memory(|m| m.has_focus(msg_id));
    if msg_focus && g.can_commit() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
        acts.push(GitAct::Commit);
    }
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.add(
            egui::TextEdit::multiline(&mut g.message)
                .id(msg_id)
                .hint_text("Commit message (required)")
                .desired_rows(2)
                .desired_width(w - 14.0),
        );
    });
    ui.add_space(4.0);

    let can = g.can_commit();
    let idle = g.busy.is_none();
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.x = 4.0;
        let main_w = w - 14.0 - 4.0 - 40.0 - 22.0;
        let btn = MaterialButton::filled("Commit").leading_icon("commit").enabled(can);
        let r = ui.add_sized([main_w, 36.0], btn);
        let r = if can {
            r
        } else if g.message.trim().is_empty() {
            r.on_hover_text("Type a commit message first")
        } else {
            r.on_hover_text("There is nothing to commit")
        };
        if r.clicked() && can {
            acts.push(GitAct::Commit);
        }
        let more = MaterialButton::filled_tonal("")
            .leading_icon(if g.expanded { "expand_less" } else { "expand_more" });
        if ui
            .add_sized([40.0, 36.0], more)
            .on_hover_text("More: Commit & Push, Push, Pull…")
            .clicked()
        {
            g.expanded = !g.expanded;
        }
    });
    if g.expanded {
        ui.add_space(4.0);
        egui::Frame::new()
            .fill(c(ColorRole::SurfaceContainer))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(4, 4))
            .show(ui, |ui| {
                let remote = g.snap.has_remote;
                if menu_row(ui, "cloud_upload", "Commit & Push", "", can && remote) {
                    acts.push(GitAct::CommitPush);
                }
                let ahead = if g.snap.ahead > 0 { format!("↑{}", g.snap.ahead) } else { String::new() };
                if menu_row(ui, "arrow_upward", "Push", &ahead, idle && remote && g.snap.has_commits) {
                    acts.push(GitAct::Push);
                }
                let behind = if g.snap.behind > 0 { format!("↓{}", g.snap.behind) } else { String::new() };
                if menu_row(ui, "arrow_downward", "Pull", &behind, idle && remote) {
                    acts.push(GitAct::Pull);
                }
                if menu_row(ui, "sync", "Fetch", "", idle && remote) {
                    acts.push(GitAct::Fetch);
                }
                let can_undo = idle && g.snap.commits.first().is_some_and(|c| !c.pushed);
                if menu_row(ui, "undo", "Undo Last Commit", "", can_undo) {
                    acts.push(GitAct::Undo);
                }
                if !remote {
                    ui.label(
                        RichText::new("  No remote configured: push, pull and fetch are off.")
                            .size(11.5)
                            .color(muted),
                    );
                }
            });
    }
    ui.add_space(6.0);

    // ---- top half: changes. bottom half: commits.
    let avail = ui.available_height();
    let bottom_h = (avail * 0.45).clamp(110.0, 460.0);
    let top_h = (avail - bottom_h - 10.0).max(90.0);

    ui.allocate_ui_with_layout(vec2(w, top_h), Layout::top_down(Align::Min), |ui| {
        ui.set_min_height(top_h);
        let staged: Vec<&Change> = g.snap.changes.iter().filter(|c| c.staged).collect();
        let unstaged: Vec<&Change> = g.snap.changes.iter().filter(|c| !c.staged).collect();
        egui::ScrollArea::vertical()
            .id_salt("git_changes")
            .auto_shrink([false, false])
            .max_height(ui.available_height())
            .show(ui, |ui| {
                if !staged.is_empty() {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0);
                        ui.label(RichText::new("STAGED CHANGES").size(11.5).strong().color(muted));
                        ui.label(RichText::new(staged.len().to_string()).size(11.5).color(c(ColorRole::OnPrimaryContainer)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_btn(ui, "remove", "Unstage all", idle) {
                                acts.push(GitAct::UnstageAll);
                            }
                        });
                    });
                    for ch in &staged {
                        change_row(ui, &root, ch, idle, &mut acts);
                    }
                    ui.add_space(6.0);
                }
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new("CHANGES").size(11.5).strong().color(muted));
                    ui.label(RichText::new(unstaged.len().to_string()).size(11.5).color(c(ColorRole::OnPrimaryContainer)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_btn(ui, "undo", "Discard all changes", idle && !g.snap.changes.is_empty()) {
                            acts.push(GitAct::DiscardAll);
                        }
                        if icon_btn(ui, "add", "Stage all changes", idle && !unstaged.is_empty()) {
                            acts.push(GitAct::StageAll);
                        }
                    });
                });
                if g.snap.changes.is_empty() {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.label(RichText::new("No changes").color(muted));
                    });
                }
                for ch in &unstaged {
                    change_row(ui, &root, ch, idle, &mut acts);
                }
            });
    });

    // ---- separator + commits
    ui.separator();
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.label(RichText::new("COMMITS").size(11.5).strong().color(muted));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.0);
            ui.label(RichText::new("local only").size(11.5).color(ORANGE));
            ui.label(RichText::new("pushed").size(11.5).color(GREEN));
        });
    });
    egui::ScrollArea::vertical()
        .id_salt("git_commits")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if g.snap.commits.is_empty() {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(RichText::new("No commits yet").color(muted));
                });
            }
            let n = g.snap.commits.len();
            for (i, cm) in g.snap.commits.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
                let p = ui.painter();
                if resp.hovered() {
                    p.rect_filled(rect, 6.0, c(ColorRole::SurfaceContainerHigh));
                }
                // A little timeline on the left.
                let x = rect.left() + 18.0;
                let line = c(ColorRole::OutlineVariant);
                if i > 0 {
                    p.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.center().y - 9.0)], egui::Stroke::new(1.5, line));
                }
                if i + 1 < n {
                    p.line_segment([egui::pos2(x, rect.center().y + 9.0), egui::pos2(x, rect.bottom())], egui::Stroke::new(1.5, line));
                }
                let (icon, col) = if cm.pushed { ("cloud_done", GREEN) } else { ("computer", ORANGE) };
                p.text(
                    egui::pos2(x, rect.center().y),
                    Align2::CENTER_CENTER,
                    material_symbol_text(icon),
                    FontId::proportional(16.0),
                    col,
                );
                let clip = egui::Rect::from_min_max(
                    egui::pos2(rect.left() + 36.0, rect.top()),
                    egui::pos2(rect.right() - 6.0, rect.bottom()),
                );
                let pc = p.with_clip_rect(clip);
                pc.text(
                    egui::pos2(clip.left(), rect.top() + 14.0),
                    Align2::LEFT_CENTER,
                    &cm.subject,
                    FontId::proportional(13.5),
                    c(ColorRole::OnSurface),
                );
                pc.text(
                    egui::pos2(clip.left(), rect.top() + 30.0),
                    Align2::LEFT_CENTER,
                    format!("{} · {} · {}", cm.short, cm.author, cm.when),
                    FontId::proportional(11.5),
                    muted,
                );
                if resp.clicked() {
                    acts.push(GitAct::OpenCommit(cm.clone()));
                }
                resp.on_hover_text(format!(
                    "{}\n{} · {}\n{}\n{}",
                    cm.subject,
                    cm.author,
                    cm.when,
                    cm.hash,
                    if cm.pushed { "Pushed to a remote" } else { "Local only: not pushed yet" }
                ));
            }
        });

    acts
}

fn change_row(ui: &mut egui::Ui, root: &Path, ch: &Change, idle: bool, acts: &mut Vec<GitAct>) {
    let ctx = ui.ctx().clone();
    let c = |r| theme::color(&ctx, r);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    // The icons sit on top of the row, so ask the pointer position directly;
    // `resp.hovered()` goes false while over one of them.
    let hovered = ui.rect_contains_pointer(rect) && ui.is_enabled();
    if hovered {
        ui.painter().rect_filled(rect, 6.0, c(ColorRole::SurfaceContainerHigh));
    }
    let (dir, name) = match ch.path.rsplit_once('/') {
        Some((d, n)) => (d, n),
        None => ("", ch.path.as_str()),
    };
    let col = kind_color(ch.kind);
    let deleted = ch.kind == ChangeKind::Deleted;
    let right_pad = if hovered { 112.0 } else { 30.0 };
    let clip = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.top()),
        egui::pos2(rect.right() - right_pad, rect.bottom()),
    );
    let pc = ui.painter().with_clip_rect(clip);
    let name_col = if deleted { col } else { c(ColorRole::OnSurface) };
    let galley = pc.layout_no_wrap(name.to_string(), FontId::proportional(13.5), name_col);
    let w = galley.size().x;
    pc.galley(egui::pos2(clip.left(), rect.center().y - galley.size().y / 2.0), galley, name_col);
    if !dir.is_empty() {
        pc.text(
            egui::pos2(clip.left() + w + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            dir,
            FontId::proportional(11.5),
            c(ColorRole::OnSurfaceVariant),
        );
    }
    ui.painter().text(
        egui::pos2(rect.right() - 14.0, rect.center().y),
        Align2::CENTER_CENTER,
        ch.kind.letter(),
        FontId::monospace(12.5),
        col,
    );
    if hovered && idle {
        // [open file] [stage / unstage] [discard]
        let specs: [(&str, &str, f32); 3] = [
            (
                if ch.kind == ChangeKind::Conflict { "merge_type" } else { "file_open" },
                if ch.kind == ChangeKind::Conflict { "Resolve conflict" } else { "Open file" },
                100.0,
            ),
            (if ch.staged { "remove" } else { "add" }, if ch.staged { "Unstage" } else { "Stage" }, 74.0),
            ("undo", "Discard changes", 48.0),
        ];
        for (i, (icon, tip, off)) in specs.iter().enumerate() {
            if i == 0 && deleted {
                continue;
            }
            let r = egui::Rect::from_center_size(egui::pos2(rect.right() - off, rect.center().y), vec2(22.0, 22.0));
            let rr = ui.interact(r, resp.id.with(("act", i)), Sense::click());
            if rr.hovered() {
                ui.painter().rect_filled(r, 11.0, c(ColorRole::OnSurface).gamma_multiply(0.14));
            }
            ui.painter().text(
                r.center(),
                Align2::CENTER_CENTER,
                material_symbol_text(icon),
                FontId::proportional(16.0),
                c(ColorRole::OnSurfaceVariant),
            );
            if rr.on_hover_text(*tip).clicked() {
                match i {
                    0 if ch.kind == ChangeKind::Conflict => acts.push(GitAct::Resolve(ch.clone())),
                    0 => acts.push(GitAct::Open(root.join(&ch.path))),
                    1 if ch.staged => acts.push(GitAct::Unstage(ch.clone())),
                    1 => acts.push(GitAct::Stage(ch.clone())),
                    _ => acts.push(GitAct::DiscardFile(ch.clone())),
                }
                return;
            }
        }
    }
    let resp = resp.on_hover_text(format!(
        "{}{}",
        ch.path,
        match ch.kind {
            ChangeKind::Untracked => "  (new, untracked)",
            ChangeKind::Deleted => "  (deleted)",
            ChangeKind::Added => "  (added)",
            ChangeKind::Conflict => "  (conflict)",
            ChangeKind::Modified => "",
        }
    ));
    if resp.clicked() {
        if ch.kind == ChangeKind::Conflict {
            acts.push(GitAct::Resolve(ch.clone()));
        } else {
            acts.push(GitAct::Diff(ch.clone()));
        }
    }
}
