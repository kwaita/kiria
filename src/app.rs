//! Application state and the main UI loop.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, vec2, Align, Align2, Color32, FontId, Id, Key, Layout, Margin, Order,
    Pos2, Rect, RichText, Sense, UiBuilder,
};
use egui_material3::{
    dialog::DialogCloseReason,
    icon_button_standard,
    material_symbol::material_symbol_text,
    menu::{menu_item, MaterialMenu},
    ColorRole, MaterialButton, MaterialDialog,
};

use crate::docs::{Doc, Jump};
use crate::debugger::{self, Debugger};
use crate::discord::Presence;
use crate::editing;
use crate::layout::{self, Node, PaneId, Tab, Zone};
use crate::lsp::{self, LspManager};
use crate::merge;
use crate::md;
use crate::editor::{self, EditCommand};
use crate::explorer::Explorer;
use crate::find::FindState;
use crate::git;
use crate::diffview::{self, DiffAct, DiffView};
use crate::media::{self, Media};
use crate::panel::Panel;
use crate::run::{self, Plan};
use crate::format;
use crate::fsutil;
use crate::mdutil;
use crate::symbols;
use crate::terminal::{TermAct, Terminal};
use crate::gitview::{self, GitAct, GitState, OpDone, Touched};
use crate::palette::{self, PaletteState};
use crate::search::{SearchState, Target};
use crate::workspace_search::{self, WorkspaceSearch};
use crate::storage::{self, Session, SessionDoc, Settings, WindowState};
use crate::theme;
use crate::topbar::{self, Action, Menu};

// ------------------------------------------------------------------- dialogs

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    Appearance,
    Editor,
    Languages,
    SourceControl,
    Media,
    Files,
    About,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PromptKind {
    NewFile,
    NewFolder,
    Rename,
    NewBranch,
}

struct Prompt {
    kind: PromptKind,
    /// Folder the new entry is created in (new file / folder).
    dir: PathBuf,
    /// The entry being renamed.
    target: Option<PathBuf>,
    input: String,
    fresh: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SideTab {
    Explorer,
    Search,
    Debug,
    Git,
}

struct DragTab {
    tab: Tab,
    from: PaneId,
}

#[derive(Clone, Copy)]
enum LspRequestKind {
    Completion,
    Hover,
    Definition,
    References,
    Format,
}

struct LspRequestContext {
    kind: LspRequestKind,
    doc_id: u64,
    /// Document revision the request was made against.
    rev: u64,
    start: usize,
    end: usize,
}

struct CompletionItem {
    label: String,
    insert: String,
}

struct CompletionPopup {
    doc_id: u64,
    rev: u64,
    start: usize,
    end: usize,
    items: Vec<CompletionItem>,
}

enum Dialog {
    DiskChanged(u64),
    Shortcuts,
    Settings,
    ConfirmClose(u64),
    ConfirmQuit,
    ConfirmDelete(PathBuf),
    /// Discard git changes: one file, or `None` for everything.
    ConfirmDiscard(Option<git::Change>),
    Prompt(Prompt),
    /// Unsaved work found after a crash.
    Recover,
}

// -------------------------------------------------------- explorer actions

struct TreeMenu {
    pos: Pos2,
    target: Option<PathBuf>,
    is_dir: bool,
    is_root: bool,
}

#[derive(Clone)]
enum TreeAct {
    Open(PathBuf),
    NewFile(PathBuf),
    NewFolder(PathBuf),
    Rename(PathBuf),
    Delete(PathBuf),
    CopyPath(PathBuf),
    CopyRelPath(PathBuf),
    Refresh,
}

fn valid_name(name: &str) -> Result<(), String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("The name cannot be empty".into());
    }
    if n == "." || n == ".." || n.contains(['/', '\\', '\0']) {
        return Err("That is not a valid file name".into());
    }
    Ok(())
}

// ----------------------------------------------------------------------- app

pub struct App {
    settings: Settings,
    saved_settings: Settings,
    applied_theme: (bool, [u8; 3]),
    explorer: Explorer,
    docs: Vec<Doc>,
    active: usize,
    next_doc_id: u64,
    untitled_counter: u32,
    search: SearchState,
    workspace_search: WorkspaceSearch,
    find: FindState,
    open_menu: Option<Menu>,
    pending_cmd: Option<EditCommand>,
    focus_editor: bool,
    toast: Option<(String, Instant)>,
    dialog: Option<Dialog>,
    settings_tab: SettingsTab,
    palette: Option<PaletteState>,
    palette_cmds: Vec<palette::Cmd>,
    tree_menu: Option<TreeMenu>,
    allow_quit: bool,
    last_title: String,
    recovered: storage::Orphans,
    last_disk_check: Instant,
    // status bar
    cursor_info: (usize, usize, usize, usize),
    cursor_count: usize,
    panes: layout::Layout,
    side_tab: SideTab,
    git: GitState,
    debugger: Debugger,
    discord_rpc: Option<Presence>,
    lsp: LspManager,
    lsp_requests: HashMap<(PathBuf, crate::highlight::Lang, u64), LspRequestContext>,
    lsp_completion: Option<CompletionPopup>,
    lsp_info: Option<String>,
    lsp_diags: HashMap<PathBuf, Vec<lsp::Diag>>,
    /// Bumped whenever `lsp_diags` changes.
    lsp_diags_gen: u64,
    /// Per document: the diagnostics placed in its text at (rev, generation).
    lsp_marks: HashMap<u64, (u64, u64, Arc<Vec<lsp::Mark>>)>,
    media: Vec<Media>,
    panels: Vec<Panel>,
    /// Documents whose tab is pinned (kept in front, not closable by accident).
    pinned: std::collections::HashSet<u64>,
    /// Shortcut overrides from keybindings.json (action name -> shortcut).
    keymap: HashMap<String, egui::KeyboardShortcut>,
    /// Paths of documents closed this session (for Reopen Closed Tab).
    closed_tabs: Vec<PathBuf>,
    /// The terminal F5 runs things in.
    run_terminal: Option<u64>,
    /// Files to open once the panes have drawn (opening edits the layout).
    pending_open: Vec<PathBuf>,
    /// The status bar's branch chip, when its menu is open.
    branch_menu: Option<Rect>,
    /// Tabs to close once the panes have finished drawing. Closing one while the
    /// layout tree is borrowed out for rendering would be overwritten.
    pending_close: Vec<Tab>,
    sync: HashMap<u64, ScrollSync>,
    /// Syntax problem under the caret (shown in the status bar).
    problem: Option<String>,
    drag: Option<DragTab>,
    pane_rects: HashMap<PaneId, Rect>,
    queued: Vec<Action>,
    started: Instant,
    // persistence
    window: WindowState,
    last_session_json: String,
    last_persist: Instant,
}

fn apply_search_replacements(
    text: &str,
    hits: &[workspace_search::Match],
    search: &WorkspaceSearch,
) -> Option<String> {
    let mut edits = hits.to_vec();
    edits.sort_by_key(|hit| std::cmp::Reverse(hit.start));
    if edits
        .iter()
        .any(|hit| text.get(hit.start..hit.end) != Some(hit.matched.as_str()))
    {
        return None;
    }

    let mut updated = text.to_owned();
    for hit in edits {
        let replacement = search.replacement_for(&hit.matched)?;
        updated.replace_range(hit.start..hit.end, &replacement);
    }
    Some(updated)
}

impl App {
    pub fn new(
        settings: Settings,
        session: Session,
        cli_path: Option<PathBuf>,
    ) -> Self {
        let mut app = Self {
            applied_theme: (settings.dark, settings.seed),
            saved_settings: settings.clone(),
            settings,
            explorer: Explorer::empty(),
            docs: Vec::new(),
            active: 0,
            next_doc_id: 1,
            untitled_counter: 0,
            search: SearchState::default(),
            workspace_search: WorkspaceSearch::default(),
            find: FindState::default(),
            open_menu: None,
            pending_cmd: None,
            focus_editor: true,
            toast: None,
            dialog: None,
            settings_tab: SettingsTab::Appearance,
            palette: None,
            palette_cmds: palette::all_commands(),
            tree_menu: None,
            allow_quit: false,
            last_title: String::new(),
            recovered: storage::Orphans::default(),
            last_disk_check: Instant::now(),
            cursor_info: (1, 1, 0, 1),
            cursor_count: 1,
            panes: layout::Layout::new(),
            side_tab: SideTab::Explorer,
            git: GitState::new(),
            debugger: Debugger::default(),
            discord_rpc: None,
            lsp: LspManager::default(),
            lsp_requests: HashMap::new(),
            lsp_completion: None,
            lsp_info: None,
            lsp_diags: HashMap::new(),
            lsp_diags_gen: 0,
            lsp_marks: HashMap::new(),
            media: Vec::new(),
            panels: Vec::new(),
            pinned: Default::default(),
            keymap: load_keymap(),
            closed_tabs: Vec::new(),
            run_terminal: None,
            pending_open: Vec::new(),
            branch_menu: None,
            pending_close: Vec::new(),
            sync: HashMap::new(),
            problem: None,
            drag: None,
            pane_rects: HashMap::new(),
            queued: Vec::new(),
            started: Instant::now(),
            window: session.window.clone().unwrap_or_default(),
            last_session_json: String::new(),
            last_persist: Instant::now(),
        };
        app.new_file();
        if let Some(p) = cli_path {
            app.open_arg(&p);
        } else if app.settings.restore_session {
            app.restore_session(&session);
        }
        app.recovered = storage::recovery_claim();
        if !app.recovered.docs.is_empty() {
            app.dialog = Some(Dialog::Recover);
        }
        app
    }

    /// Opens a path given on the command line: a folder, or a file.
    fn open_arg(&mut self, path: &Path) {
        if path.is_dir() {
            self.explorer.open_folder(path);
        } else if path.is_file() {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                self.explorer.open_folder(parent);
            }
            self.open_path(path);
        }
    }

    // ------------------------------------------------------------- session

    fn restore_session(&mut self, s: &Session) {
        if let Some(root) = s.root.as_deref().map(PathBuf::from).filter(|p| p.is_dir()) {
            self.explorer.open_folder(&root);
            for id in &s.expanded {
                self.explorer.set_expanded(Path::new(id), true);
            }
        }
        let mut opened = Vec::new();
        for d in &s.docs {
            let p = PathBuf::from(&d.path);
            if p.is_file() {
                self.open_path(&p);
                if let Some(doc) = self.docs.iter_mut().find(|x| x.path.as_deref() == Some(p.as_path())) {
                    doc.jump = Some(Jump {
                        start: d.cursor,
                        end: d.cursor,
                        select: true,
                        focus: true,
                    });
                    opened.push(doc.id);
                }
            }
        }
        if let Some(id) = opened.get(s.active).or(opened.first()) {
            if let Some(i) = self.docs.iter().position(|d| d.id == *id) {
                self.activate(i);
            }
        }
        self.restore_layout(s);
    }

    /// Puts the tabs back into the split panes they were in.
    fn restore_layout(&mut self, s: &Session) {
        let Some(node) = &s.layout else { return };
        let mut media_paths = Vec::new();
        collect_media(node, &mut media_paths);
        for p in media_paths {
            if Path::new(&p).is_file() {
                self.add_media(Path::new(&p), false);
            }
        }
        let docs = &self.docs;
        let media = &self.media;
        let resolve = |t: &storage::SessionTab| -> Option<Tab> {
            let find = |p: &str| docs.iter().find(|d| d.path.as_deref() == Some(Path::new(p))).map(|d| d.id);
            match t {
                storage::SessionTab::Doc(p) => find(p).map(Tab::Doc),
                storage::SessionTab::Preview(p) => find(p).map(Tab::Preview),
                storage::SessionTab::Media(p) => {
                    media.iter().find(|m| m.path == Path::new(p)).map(|m| Tab::Media(m.id))
                }
            }
        };
        let Some(mut lay) = layout::Layout::from_session(node, s.focused_pane, &resolve) else { return };
        // Documents that were open but are in no saved pane go to the focused one.
        let placed: Vec<u64> = lay.panes.iter().flat_map(|p| p.tabs.iter().map(|t| t.doc_id())).collect();
        let focus = lay.focused;
        for d in &self.docs {
            if d.path.is_some() && !placed.contains(&d.id) {
                if let Some(p) = lay.pane_mut(focus) {
                    p.tabs.push(Tab::Doc(d.id));
                }
            }
        }
        self.panes = lay;
        self.sync_active();
        self.focus_editor = true;
    }

    fn build_session(&self) -> Session {
        let with_path: Vec<&Doc> = self.docs.iter().filter(|d| d.path.is_some()).collect();
        let active_id = self.docs.get(self.active).map(|d| d.id);
        let path_of = |t: Tab| -> Option<String> {
            if let Tab::Media(id) = t {
                return self.media.iter().find(|m| m.id == id).map(|m| m.path.to_string_lossy().into_owned());
            }
            self.docs
                .iter()
                .find(|d| d.id == t.doc_id())
                .and_then(|d| d.path.as_ref())
                .map(|p| p.to_string_lossy().into_owned())
        };
        let (layout, focused_pane) = match self.panes.to_session(&path_of) {
            Some((n, f)) => (Some(n), f),
            None => (None, 0),
        };
        Session {
            layout,
            focused_pane,
            root: self
                .explorer
                .root
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            docs: with_path
                .iter()
                .map(|d| SessionDoc {
                    path: d.path.as_ref().unwrap().to_string_lossy().into_owned(),
                    cursor: d.cursor_char,
                })
                .collect(),
            active: with_path
                .iter()
                .position(|d| Some(d.id) == active_id)
                .unwrap_or(0),
            expanded: {
                let mut v: Vec<String> = self
                    .explorer
                    .expanded_paths()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                v.sort();
                v
            },
            window: Some(self.window.clone()),
        }
    }

    fn persist(&mut self, force: bool) {
        if !force && self.last_persist.elapsed() < Duration::from_millis(900) {
            return;
        }
        self.last_persist = Instant::now();
        if self.settings != self.saved_settings {
            self.settings.save();
            self.saved_settings = self.settings.clone();
        }
        let json = self.build_session().to_json();
        if json != self.last_session_json {
            Session::save_json(&json);
            if let Some(root) = &self.explorer.root {
                Session::save_json_for(&root.to_string_lossy(), &json);
            }
            self.last_session_json = json;
        }
    }

    /// Lets go of every held file, before we (or Git) rename, move, delete or
    /// rewrite files. The next frame takes the holds again.
    fn release_holds(&mut self) {
        for d in &mut self.docs {
            d.release_hold();
        }
    }

    fn sync_holds(&mut self) {
        let enabled = self.settings.hold_unsaved_files && self.git.busy.is_none() && !self.allow_quit;
        for d in &mut self.docs {
            d.sync_hold(enabled);
        }
    }

    /// Picks up changes other programs made to open files, and asks about
    /// the ones that collide with unsaved edits.
    fn check_disk(&mut self) {
        // While Git is rewriting files, wait for it to report what it touched.
        if self.git.busy.is_none() && self.last_disk_check.elapsed() >= Duration::from_secs(1) {
            self.last_disk_check = Instant::now();
            for d in &mut self.docs {
                let cursor = d.cursor_char;
                if d.poll_disk() {
                    let c = cursor.min(d.text.chars().count());
                    d.jump = Some(Jump { start: c, end: c, select: true, focus: false });
                }
            }
        }
        if self.dialog.is_none() {
            if let Some(d) = self
                .docs
                .iter_mut()
                .find(|d| d.dirty && d.disk_conflict && !d.conflict_prompted)
            {
                d.conflict_prompted = true;
                self.dialog = Some(Dialog::DiskChanged(d.id));
            }
        }
    }

    /// Autosave to disk and crash-recovery snapshots.
    fn background_work(&mut self) {
        let now = Instant::now();
        self.check_disk();
        self.sync_holds();

        if self.settings.autosave {
            let delay = Duration::from_secs_f32(self.settings.autosave_delay_secs);
            for i in 0..self.docs.len() {
                let d = &self.docs[i];
                let due = d.dirty
                    && !d.disk_conflict
                    && d.path.is_some()
                    && d.last_edit.is_some_and(|t| now.duration_since(t) >= delay);
                if due {
                    let path = d.path.clone().unwrap();
                    if let Err(e) = self.docs[i].save_to(&path) {
                        self.docs[i].last_edit = None;
                        // A conflict gets its own dialog.
                        if !self.docs[i].disk_conflict {
                            self.say(format!("Autosave failed: {e}"));
                        }
                    } else {
                        self.git.poke();
                    }
                }
            }
        }

        for d in &mut self.docs {
            if d.dirty && !self.allow_quit && d.snapshot_rev != Some(d.rev) {
                let idle = d
                    .last_edit
                    .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(800));
                let stale = d
                    .last_snapshot
                    .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(4));
                if idle || stale {
                    storage::recovery_write(&d.recovery_key, &d.snapshot());
                    d.snapshot_rev = Some(d.rev);
                    d.last_snapshot = Some(now);
                }
            }
        }
    }

    fn restore_recovered(&mut self) {
        let list = std::mem::take(&mut self.recovered.docs);
        let count = list.len();
        for r in list {
            let existing = r
                .path
                .as_deref()
                .and_then(|p| self.docs.iter().position(|d| d.path.as_deref() == Some(Path::new(p))));
            let id = self.alloc_id();
            self.untitled_counter += 1;
            let doc = Doc::from_recovered(id, self.untitled_counter, r);
            match existing {
                Some(i) => {
                    storage::recovery_remove(&self.docs[i].recovery_key);
                    let mut doc = doc;
                    doc.id = self.docs[i].id; // keep the tab pointing at it
                    self.docs[i] = doc;
                }
                None => {
                    // Drop an untouched empty "Untitled" tab first.
                    if self.docs.len() == 1
                        && self.docs[0].path.is_none()
                        && !self.docs[0].dirty
                        && self.docs[0].text.is_empty()
                    {
                        self.panes.remove_doc(self.docs[0].id);
                        self.docs.clear();
                    }
                    let id = doc.id;
                    self.docs.push(doc);
                    let f = self.panes.focused;
                    self.panes.show_in(f, Tab::Doc(id));
                }
            }
        }
        // Write our own snapshots before dropping the old ones.
        for d in self.docs.iter_mut().filter(|d| d.dirty) {
            storage::recovery_write(&d.recovery_key, &d.snapshot());
            d.snapshot_rev = Some(d.rev);
        }
        self.recovered.delete();
        if !self.docs.is_empty() {
            self.activate(self.docs.len() - 1);
        }
        self.say(format!("Restored {count} unsaved file{}", if count == 1 { "" } else { "s" }));
    }

    // ---------------------------------------------------------------- docs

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

    /// Points `self.active` at the document shown in the focused pane.
    fn sync_active(&mut self) {
        if let Some(tab) = self.panes.active_tab() {
            if let Some(i) = self.docs.iter().position(|d| d.id == tab.doc_id()) {
                self.active = i;
            }
        }
    }

    fn sync_active_if_needed(&mut self) {
        if !self.docs.is_empty() {
            self.sync_active();
        }
    }

    fn activate(&mut self, index: usize) {
        if index < self.docs.len() {
            let id = self.docs[index].id;
            if !self.panes.activate_tab(Tab::Doc(id)) {
                let f = self.panes.focused;
                self.panes.show_in(f, Tab::Doc(id));
            }
            self.active = index;
            self.focus_editor = true;
        }
    }

    /// Opens an image / audio file in its own tab. `place` puts the tab in the focused pane.
    fn add_media(&mut self, path: &Path, place: bool) -> u64 {
        if let Some(m) = self.media.iter().find(|m| m.path == path) {
            let id = m.id;
            if place {
                self.show_media_tab(id);
            }
            return id;
        }
        let id = self.alloc_id();
        let item = Media::new(id, path, self.settings.media_volume, self.settings.media_autoplay);
        self.media.push(item);
        if place {
            self.show_media_tab(id);
        }
        id
    }

    /// Pins or unpins a document tab; pinned tabs sit at the front of their pane.
    fn toggle_pin(&mut self, id: u64) {
        if !self.pinned.remove(&id) {
            self.pinned.insert(id);
        }
        let pinned = self.pinned.clone();
        for p in &mut self.panes.panes {
            // Stable sort: pinned first, everything else keeps its order.
            let active = p.tabs.get(p.active).copied();
            p.tabs.sort_by_key(|t| !matches!(t, Tab::Doc(d) if pinned.contains(d)));
            if let Some(a) = active {
                p.active = p.tabs.iter().position(|t| *t == a).unwrap_or(0);
            }
        }
    }

    fn close_panel(&mut self, id: u64) {
        self.panels.retain(|p| p.id() != id);
        self.panes.remove_tab(Tab::Panel(id));
        self.sync_active();
    }

    /// Shows a panel as a tab in the focused pane (or where it already is).
    fn show_panel(&mut self, id: u64) {
        let pane = self.panes.find_tab(Tab::Panel(id)).map(|(p, _)| p).unwrap_or(self.panes.focused);
        self.panes.show_in(pane, Tab::Panel(id));
        self.panes.focused = pane;
        self.sync_active();
    }

    fn show_media_tab(&mut self, id: u64) {
        let pane = self.panes.find_tab(Tab::Media(id)).map(|(p, _)| p).unwrap_or(self.panes.focused);
        self.panes.show_in(pane, Tab::Media(id));
        self.panes.focused = pane;
        self.sync_active();
    }

    fn close_media(&mut self, id: u64) {
        self.panes.remove_tab(Tab::Media(id));
        if let Some(i) = self.media.iter().position(|m| m.id == id) {
            self.media[i].stop();
            self.media.remove(i);
        }
        self.sync_active();
    }

    fn open_path(&mut self, path: &Path) {
        if media::kind_of(path).is_some() {
            self.add_media(path, true);
            return;
        }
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
                // Replace an untouched empty "Untitled" tab instead of piling up.
                if self.docs.len() == 1
                    && self.docs[0].path.is_none()
                    && !self.docs[0].dirty
                    && self.docs[0].text.is_empty()
                {
                    self.panes.remove_doc(self.docs[0].id);
                    self.docs.clear();
                }
                self.docs.push(doc);
                self.activate(self.docs.len() - 1);
            }
            Err(e) => self.say(format!("Could not open {}: {e}", display_name(path))),
        }
    }

    /// Opens `path` in a new pane to the right of the focused one (Alt+click).
    fn open_split(&mut self, path: &Path) {
        if media::kind_of(path).is_some() {
            let id = self.add_media(path, false);
            let from = self.panes.focused;
            self.panes.drop_tab(from, layout::Zone::Right, Tab::Media(id));
            self.sync_active();
            return;
        }
        if self.docs.is_empty() {
            self.open_path(path);
            return;
        }
        let id = match self.docs.iter().find(|d| d.path.as_deref() == Some(path)) {
            Some(d) => d.id,
            None => {
                let id = self.alloc_id();
                match Doc::open(id, path) {
                    Ok(doc) => {
                        self.docs.push(doc);
                        id
                    }
                    Err(e) => {
                        self.say(format!("Could not open {}: {e}", display_name(path)));
                        return;
                    }
                }
            }
        };
        let cur = self.panes.focused;
        self.panes.drop_tab(cur, Zone::Right, Tab::Doc(id));
        self.sync_active();
        self.focus_editor = true;
    }

    fn save_doc(&mut self, index: usize) -> bool {
        let Some(path) = self.docs.get(index).and_then(|d| d.path.clone()) else {
            return self.save_doc_as(index);
        };
        let (trim, nl) = (self.settings.trim_trailing_whitespace, self.settings.ensure_final_newline);
        self.docs[index].normalize_for_save(trim, nl);
        let result = self.docs[index].save_to(&path);
        match result {
            Ok(()) => {
                self.git.poke();
                if path == storage::keybindings_path() {
                    self.keymap = load_keymap();
                }
                let name = self.docs[index].name();
                self.say(format!("Saved {name}"));
                true
            }
            Err(e) => {
                if self.docs[index].disk_conflict {
                    // What is in the tab is not what is on disk: ask (again).
                    if !self.docs[index].dirty {
                        self.docs[index].touch();
                    }
                    self.docs[index].conflict_prompted = false;
                } else {
                    if e.kind() == std::io::ErrorKind::PermissionDenied {
                        self.say("Could not save: the file is read-only or busy (another window may hold unsaved edits).");
                    } else {
                        self.say(format!("Could not save: {e}"));
                    }
                }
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
                self.git.poke();
                true
            }
            Err(e) => {
                self.say(format!("Could not save: {e}"));
                false
            }
        }
    }

    /// Opens `dir` in the explorer and remembers it in the recent list.
    fn open_folder(&mut self, dir: &Path) {
        // Leave the current folder's tabs as they are for next time, then bring
        // back what this folder looked like when it was last open.
        self.persist(true);
        if self.explorer.root.as_deref() != Some(dir) {
            for i in (0..self.docs.len()).rev() {
                if !self.docs[i].dirty {
                    self.close_doc(i);
                }
            }
            for id in self.media.iter().map(|m| m.id).collect::<Vec<_>>() {
                self.close_media(id);
            }
            for id in self.panels.iter().map(|p| p.id()).collect::<Vec<_>>() {
                self.close_panel(id);
            }
        }
        self.explorer.open_folder(dir);
        let saved = Session::load_for(&dir.to_string_lossy());
        if let Some(sess) = saved.filter(|_| self.docs.iter().all(|d| !d.dirty)) {
            self.restore_session(&sess);
        }
        self.search = SearchState::default();
        let s = dir.to_string_lossy().into_owned();
        self.settings.recent_folders.retain(|r| *r != s);
        self.settings.recent_folders.insert(0, s);
        self.settings.recent_folders.truncate(10);
        self.git.poke();
    }

    fn close_doc(&mut self, index: usize) {
        if index >= self.docs.len() {
            return;
        }
        let doc = self.docs.remove(index);
        self.pinned.remove(&doc.id);
        if let Some(p) = &doc.path {
            self.closed_tabs.retain(|x| x != p);
            self.closed_tabs.push(p.clone());
        }
        storage::recovery_remove(&doc.recovery_key);
        self.panes.remove_doc(doc.id);
        if self.docs.is_empty() {
            self.active = 0;
            self.find.open = false;
        } else {
            self.sync_active();
            let a = self.active.min(self.docs.len() - 1);
            self.activate(a);
        }
    }

    fn request_close(&mut self, index: usize) {
        if self.docs.get(index).is_some_and(|d| self.pinned.contains(&d.id)) {
            self.say("This tab is pinned. Right-click it to unpin first.");
            return;
        }
        match self.docs.get(index) {
            Some(d) if d.dirty => self.dialog = Some(Dialog::ConfirmClose(d.id)),
            Some(_) => self.close_doc(index),
            None => {}
        }
    }

    fn has_unsaved(&self) -> bool {
        self.docs.iter().any(|d| d.dirty)
    }

    /// Is document `did` shown with its preview in two different panes?
    fn live_pair(&self, did: u64) -> bool {
        if !self.settings.md_sync_scroll {
            return false;
        }
        match (self.panes.find_tab(Tab::Doc(did)), self.panes.find_tab(Tab::Preview(did))) {
            (Some((pa, ia)), Some((pb, ib))) => {
                pa != pb
                    && self.panes.pane(pa).is_some_and(|p| p.active == ia)
                    && self.panes.pane(pb).is_some_and(|p| p.active == ib)
            }
            _ => false,
        }
    }

    // ------------------------------------------------------------------ git

    /// The folder Git is asked about: the open folder, else the active file's.
    fn git_dir(&self) -> Option<PathBuf> {
        self.explorer.root.clone().or_else(|| {
            self.docs
                .get(self.active)
                .and_then(|d| d.path.as_deref())
                .and_then(Path::parent)
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
        })
    }

    /// Collects finished git work and starts the next refresh.
    fn git_tick(&mut self, ctx: &egui::Context) {
        let (snap, done) = self.git.poll();
        if let Some(s) = snap {
            self.explorer.set_git(s.root.as_deref(), &s.changes);
            for d in &mut self.docs {
                let base = d.path.as_ref().and_then(|p| s.baselines.get(p)).cloned().flatten();
                d.set_git_base(base);
            }
        }
        if let Some(d) = done {
            match d.result {
                Ok(m) => self.say(m),
                Err(e) => self.say(e),
            }
            self.reload_all_diffs();
            let root = self.git.root().map(Path::to_path_buf);
            match d.touched {
                Touched::Nothing => {}
                Touched::Discarded(list) => {
                    self.reload_where(|p| list.iter().any(|x| same_file(x, p)), true);
                }
                Touched::DiscardedAll => {
                    if let Some(r) = root {
                        self.reload_where(|p| same_file_under(&r, p), true);
                    }
                }
                Touched::External => self.reload_where(|_| true, false),
            }
        }
        let docs: Vec<PathBuf> = self.docs.iter().filter_map(|d| d.path.clone()).collect();
        let base = self.settings.git_refresh_secs;
        let secs = base;
        let dir = self.git_dir();
        self.git.maybe_refresh(
            ctx,
            dir,
            docs,
            Duration::from_secs_f32(secs),
            self.settings.git_history_limit as usize,
        );
    }

    /// Re-reads open files from disk. `force` also drops unsaved edits and
    /// closes the tab of a file that no longer exists.
    fn reload_where(&mut self, pick: impl Fn(&Path) -> bool, force: bool) {
        let mut gone = Vec::new();
        for i in 0..self.docs.len() {
            let Some(p) = self.docs[i].path.clone() else { continue };
            if !pick(&p) || (!force && self.docs[i].dirty) {
                continue;
            }
            if !p.exists() {
                if force {
                    gone.push(self.docs[i].id);
                }
                continue;
            }
            if !force {
                let same = fs::read_to_string(&p)
                    .is_ok_and(|t| t.replace("\r\n", "\n") == self.docs[i].text);
                if same {
                    continue;
                }
            }
            let cursor = self.docs[i].cursor_char;
            if self.docs[i].reload_from_disk().is_ok() {
                let c = cursor.min(self.docs[i].text.chars().count());
                self.docs[i].jump = Some(Jump { start: c, end: c, select: true, focus: false });
            }
        }
        for id in gone {
            if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                self.docs[i].dirty = false;
                self.close_doc(i);
            }
        }
    }

    fn git_act(&mut self, ctx: &egui::Context, act: GitAct) {
        // Git may need to replace any of them.
        self.release_holds();
        match act {
            GitAct::Open(p) => self.open_path(&p),
            GitAct::Resolve(change) => self.open_merge(&change),
            GitAct::Refresh => self.git.poke(),
            GitAct::Diff(ch) => self.open_diff(diffview::Source::File(ch)),
            GitAct::OpenCommit(c) => {
                self.open_diff(diffview::Source::Commit { hash: c.hash, short: c.short })
            }
            GitAct::NewBranch => {
                let dir = self.git.root().map(Path::to_path_buf).unwrap_or_default();
                self.start_prompt(PromptKind::NewBranch, dir, None, String::new());
            }
            GitAct::SwitchBranch(name) => {
                let Some(root) = self.git.root().map(Path::to_path_buf) else { return };
                self.git.start_op(ctx, "Switching branch…", move || OpDone {
                    result: git::checkout(&root, &name),
                    touched: Touched::External,
                    clear_message: false,
                });
            }
            GitAct::Init => {
                let Some(dir) = self.git_dir() else { return };
                self.git.start_op(ctx, "Initializing…", move || OpDone {
                    result: git::init(&dir),
                    touched: Touched::Nothing,
                    clear_message: false,
                });
            }
            GitAct::DiscardFile(ch) => {
                if self.settings.git_confirm_discard {
                    self.dialog = Some(Dialog::ConfirmDiscard(Some(ch)));
                } else {
                    self.perform_discard(ctx, Some(ch));
                }
            }
            GitAct::DiscardAll => {
                if self.settings.git_confirm_discard {
                    self.dialog = Some(Dialog::ConfirmDiscard(None));
                } else {
                    self.perform_discard(ctx, None);
                }
            }
            other => {
                let Some(root) = self.git.root().map(Path::to_path_buf) else { return };
                match other {
                    GitAct::Commit | GitAct::CommitPush => {
                        let msg = self.git.message.trim().to_string();
                        if msg.is_empty() {
                            self.say("Write a commit message first");
                            return;
                        }
                        // Commit what the editor shows, not what was last on disk.
                        for i in 0..self.docs.len() {
                            let d = &self.docs[i];
                            if let (true, Some(p)) = (d.dirty, d.path.clone()) {
                                if same_file_under(&root, &p) {
                                    let _ = self.docs[i].save_to(&p);
                                }
                            }
                        }
                        let push = matches!(other, GitAct::CommitPush);
                        self.git.start_op(
                            ctx,
                            if push { "Committing & pushing…" } else { "Committing…" },
                            move || {
                                if let Err(e) = git::commit(&root, &msg) {
                                    return OpDone { result: Err(e), touched: Touched::Nothing, clear_message: false };
                                }
                                let result = if push {
                                    git::push(&root)
                                        .map(|_| "Committed and pushed".to_string())
                                        .map_err(|e| format!("Committed, but the push failed: {e}"))
                                } else {
                                    Ok("Committed".to_string())
                                };
                                OpDone { result, touched: Touched::Nothing, clear_message: true }
                            },
                        );
                    }
                    GitAct::Stage(ch) => {
                        self.git.start_op(ctx, "Staging…", move || OpDone {
                            result: git::stage(&root, &ch.path),
                            touched: Touched::Nothing,
                            clear_message: false,
                        });
                    }
                    GitAct::Unstage(ch) => {
                        let hc = self.git.snap.has_commits;
                        self.git.start_op(ctx, "Unstaging…", move || OpDone {
                            result: git::unstage(&root, &ch.path, hc),
                            touched: Touched::Nothing,
                            clear_message: false,
                        });
                    }
                    GitAct::StageAll => {
                        self.git.start_op(ctx, "Staging…", move || OpDone {
                            result: git::stage_all(&root),
                            touched: Touched::Nothing,
                            clear_message: false,
                        });
                    }
                    GitAct::UnstageAll => {
                        let hc = self.git.snap.has_commits;
                        self.git.start_op(ctx, "Unstaging…", move || OpDone {
                            result: git::unstage_all(&root, hc),
                            touched: Touched::Nothing,
                            clear_message: false,
                        });
                    }
                    GitAct::Push => {
                        self.git.start_op(ctx, "Pushing…", move || OpDone {
                            result: git::push(&root),
                            touched: Touched::Nothing,
                            clear_message: false,
                        });
                    }
                    GitAct::Pull => {
                        self.git.start_op(ctx, "Pulling…", move || OpDone {
                            result: git::pull(&root),
                            touched: Touched::External,
                            clear_message: false,
                        });
                    }
                    GitAct::Fetch => {
                        self.git.start_op(ctx, "Fetching…", move || OpDone {
                            result: git::fetch(&root),
                            touched: Touched::Nothing,
                            clear_message: false,
                        });
                    }
                    GitAct::Undo => {
                        self.git.start_op(ctx, "Undoing…", move || OpDone {
                            result: git::undo_last_commit(&root),
                            touched: Touched::Nothing,
                            clear_message: false,
                        });
                    }
                    _ => {}
                }
            }
        }
    }

    fn perform_discard(&mut self, ctx: &egui::Context, target: Option<git::Change>) {
        let Some(root) = self.git.root().map(Path::to_path_buf) else { return };
        let has_commits = self.git.snap.has_commits;
        // Keep autosave from writing the edits back while git resets the files.
        for d in &mut self.docs {
            let hit = d.path.as_deref().is_some_and(|p| match &target {
                Some(ch) => same_file(&root.join(&ch.path), p),
                None => same_file_under(&root, p),
            });
            if hit {
                d.last_edit = None;
            }
        }
        match target {
            Some(ch) => {
                let abs = root.join(&ch.path);
                self.release_holds();
                self.git.start_op(ctx, "Discarding…", move || OpDone {
                    result: git::discard_file(&root, &ch, has_commits),
                    touched: Touched::Discarded(vec![abs]),
                    clear_message: false,
                });
            }
            None => {
                self.release_holds();
                self.git.start_op(ctx, "Discarding…", move || OpDone {
                    result: git::discard_all(&root, has_commits),
                    touched: Touched::DiscardedAll,
                    clear_message: false,
                });
            }
        }
    }

    fn open_merge(&mut self, change: &git::Change) {
        let Some(root) = self.git.root().map(Path::to_path_buf) else { return };
        let path = root.join(&change.path);
        if let Some(id) = self.panels.iter().find_map(|p| match p {
            Panel::Merge(m) if m.path == path => Some(m.id),
            _ => None,
        }) {
            self.show_panel(id);
            return;
        }
        let source = self
            .docs
            .iter()
            .find(|d| d.path.as_deref() == Some(path.as_path()))
            .map(|d| Ok(d.text.clone()))
            .unwrap_or_else(|| fs::read_to_string(&path));
        match source {
            Ok(text) => {
                let id = self.alloc_id();
                match merge::MergeView::parse(id, path.clone(), &text) {
                    Ok(view) => {
                        self.panels.push(Panel::Merge(view));
                        self.show_panel(id);
                    }
                    Err(error) => self.say(format!("Could not open merge conflict: {error}")),
                }
            }
            Err(error) => self.say(format!("Could not open merge conflict: {error}")),
        }
    }

    fn apply_merge(&mut self, id: u64, text: String) {
        let Some(path) = self.panels.iter().find_map(|p| match p {
            Panel::Merge(m) if m.id == id => Some(m.path.clone()),
            _ => None,
        }) else {
            return;
        };
        let saved = if let Some(index) = self.docs.iter().position(|d| d.path.as_deref() == Some(path.as_path())) {
            self.docs[index].text = text;
            self.docs[index].touch();
            self.save_doc(index)
        } else {
            match fsutil::write_atomic(&path, text.as_bytes()) {
                Ok(()) => {
                    self.git.poke();
                    true
                }
                Err(e) => {
                    self.say(format!("Could not apply merge resolution: {e}"));
                    false
                }
            }
        };
        if saved {
            self.close_panel(id);
            self.explorer.refresh();
        }
    }

    // ------------------------------------------------------ file operations

    fn create_entry(&mut self, kind: PromptKind, dir: &Path, name: &str) -> Result<(), String> {
        valid_name(name)?;
        let path = dir.join(name.trim());
        if path.exists() {
            return Err(format!("“{}” already exists", name.trim()));
        }
        match kind {
            PromptKind::NewFile => {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map_err(|e| e.to_string())?;
            }
            PromptKind::NewFolder => fs::create_dir(&path).map_err(|e| e.to_string())?,
            PromptKind::Rename | PromptKind::NewBranch => unreachable!(),
        }
        self.explorer.refresh();
        self.explorer.set_expanded(dir, true);
        if kind == PromptKind::NewFile {
            self.open_path(&path);
        }
        Ok(())
    }

    fn rename_entry(&mut self, old: &Path, name: &str) -> Result<(), String> {
        self.release_holds();
        valid_name(name)?;
        let new = old
            .parent()
            .ok_or("Cannot rename this item")?
            .join(name.trim());
        if new == old {
            return Ok(());
        }
        if new.exists() {
            return Err(format!("“{}” already exists", name.trim()));
        }
        fs::rename(old, &new).map_err(|e| e.to_string())?;
        for d in &mut self.docs {
            if let Some(p) = &d.path {
                if p == old || p.starts_with(old) {
                    let rest = p.strip_prefix(old).unwrap_or(Path::new(""));
                    let np = if rest.as_os_str().is_empty() { new.clone() } else { new.join(rest) };
                    d.lang = crate::highlight::Lang::from_path(Some(&np));
                    d.path = Some(np);
                }
            }
        }
        self.explorer.refresh();
        Ok(())
    }

    /// Moves a file or folder to the system Trash / Recycle Bin. Tabs with
    /// unsaved edits stay open; returns how many did.
    fn delete_entry(&mut self, path: &Path) -> Result<usize, String> {
        self.release_holds();
        trash::delete(path).map_err(|e| e.to_string())?;
        let mut kept = 0;
        for i in (0..self.docs.len()).rev() {
            let d = &mut self.docs[i];
            if !d.path.as_deref().is_some_and(|p| p.starts_with(path)) {
                continue;
            }
            if d.dirty {
                // Autosave must not bring the file back.
                d.disk_conflict = true;
                d.conflict_prompted = true;
                kept += 1;
            } else {
                self.close_doc(i);
            }
        }
        let gone: Vec<u64> = self.media.iter().filter(|m| m.path.starts_with(path)).map(|m| m.id).collect();
        for id in gone {
            self.close_media(id);
        }
        self.explorer.refresh();
        self.git.poke();
        Ok(kept)
    }

    fn handle_tree(&mut self, ctx: &egui::Context, act: TreeAct) {
        match act {
            TreeAct::Open(p) => self.open_path(&p),
            TreeAct::NewFile(dir) => self.start_prompt(PromptKind::NewFile, dir, None, String::new()),
            TreeAct::NewFolder(dir) => {
                self.start_prompt(PromptKind::NewFolder, dir, None, String::new())
            }
            TreeAct::Rename(p) => {
                let dir = p.parent().map(Path::to_path_buf).unwrap_or_default();
                let name = display_name(&p);
                self.start_prompt(PromptKind::Rename, dir, Some(p), name);
            }
            TreeAct::Delete(p) => self.dialog = Some(Dialog::ConfirmDelete(p)),
            TreeAct::CopyPath(p) => {
                ctx.copy_text(p.to_string_lossy().into_owned());
                self.say("Path copied");
            }
            TreeAct::CopyRelPath(p) => {
                let rel = self
                    .explorer
                    .root
                    .as_deref()
                    .and_then(|r| p.strip_prefix(r).ok())
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .into_owned();
                ctx.copy_text(rel);
                self.say("Relative path copied");
            }
            TreeAct::Refresh => self.explorer.refresh(),
        }
    }

    /// Moves a file or folder (drag and drop in the explorer) and keeps open tabs pointing at it.
    fn move_path(&mut self, src: &Path, dst_dir: &Path) {
        self.release_holds();
        let Some(name) = src.file_name() else { return };
        let dst = dst_dir.join(name);
        if src.parent() == Some(dst_dir) || dst_dir.starts_with(src) {
            return;
        }
        if dst.exists() {
            self.say(format!("“{}” already exists in that folder", name.to_string_lossy()));
            return;
        }
        match fs::rename(src, &dst) {
            Ok(()) => {
                for d in &mut self.docs {
                    if let Some(rel) = d.path.as_deref().and_then(|p| p.strip_prefix(src).ok()).map(Path::to_path_buf) {
                        d.path = Some(if rel.as_os_str().is_empty() { dst.clone() } else { dst.join(rel) });
                    }
                }
                for m in &mut self.media {
                    if let Ok(rel) = m.path.strip_prefix(src) {
                        let rel = rel.to_path_buf();
                        m.path = if rel.as_os_str().is_empty() { dst.clone() } else { dst.join(rel) };
                    }
                }
                self.explorer.refresh();
                self.explorer.set_expanded(dst_dir, true);
                self.git.poke();
                self.say(format!("Moved to {}", dst_dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            }
            Err(e) => self.say(format!("Could not move: {e}")),
        }
    }

    fn start_prompt(&mut self, kind: PromptKind, dir: PathBuf, target: Option<PathBuf>, input: String) {
        self.dialog = Some(Dialog::Prompt(Prompt {
            kind,
            dir,
            target,
            input,
            fresh: true,
        }));
    }

    // ------------------------------------------------------------- actions

    fn apply_settings(&mut self, ctx: &egui::Context) {
        let now = (self.settings.dark, self.settings.seed);
        if now != self.applied_theme {
            theme::apply(ctx, now.0, now.1);
            self.applied_theme = now;
        }
        if (ctx.zoom_factor() - self.settings.ui_scale).abs() > 0.001 {
            ctx.set_zoom_factor(self.settings.ui_scale);
        }
    }

    fn open_find(&mut self, ctx: &egui::Context, replace: bool) {
        if self.docs.is_empty() {
            return;
        }
        self.find.open = true;
        self.find.focus_query = true;
        if replace {
            self.find.show_replace = true;
        }
        if let Some(doc) = self.docs.get(self.active) {
            if let Some(sel) = editor::selected_text(ctx, doc) {
                if !sel.contains('\n') && sel.chars().count() <= 100 {
                    self.find.query = sel;
                }
            }
        }
    }

    fn find_step(&mut self, forward: bool, select: bool) {
        let range = if forward { self.find.next() } else { self.find.prev() };
        if let (Some((s, e)), Some(doc)) = (range, self.docs.get_mut(self.active)) {
            doc.jump = Some(Jump {
                start: s,
                end: e,
                select,
                focus: select,
            });
        }
    }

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
                    self.open_folder(&dir);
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
            Action::CloseTab => match self.panes.active_tab() {
                Some(Tab::Media(id)) => self.close_media(id),
                Some(Tab::Panel(id)) => self.close_panel(id),
                Some(Tab::Preview(_)) => {
                    if let Some(t) = self.panes.active_tab() {
                        self.panes.remove_tab(t);
                        self.sync_active();
                    }
                }
                _ => {
                    if !self.docs.is_empty() {
                        self.request_close(self.active);
                    }
                }
            },
            Action::ToggleWordWrap => {
                self.settings.word_wrap = !self.settings.word_wrap;
                let on = self.settings.word_wrap;
                self.say(format!("Word wrap {}", if on { "on" } else { "off" }));
            }
            Action::ToggleTerminal => {
                let on_terminal = matches!(
                    self.panes.active_tab(),
                    Some(Tab::Panel(id)) if self.terminal_ids().contains(&id)
                );
                match self.terminal_ids().last().copied() {
                    Some(id) if !on_terminal => self.show_panel(id),
                    _ => self.new_terminal(ctx),
                }
            }
            Action::Run => self.run_project(ctx),
            Action::LspCompletion => self.lsp_action(LspRequestKind::Completion),
            Action::LspHover => self.lsp_action(LspRequestKind::Hover),
            Action::LspDefinition => self.lsp_action(LspRequestKind::Definition),
            Action::LspReferences => self.lsp_action(LspRequestKind::References),
            Action::LspFormat => self.lsp_action(LspRequestKind::Format),
            Action::DebugStart => self.debugger_action(debugger::Action::Start),
            Action::DebugContinue => self.debugger_action(debugger::Action::Continue),
            Action::DebugStop => self.debugger_action(debugger::Action::Stop),
            Action::DebugStepOver => self.debugger_action(debugger::Action::StepOver),
            Action::DebugStepInto => self.debugger_action(debugger::Action::StepInto),
            Action::DebugStepOut => self.debugger_action(debugger::Action::StepOut),
            Action::DebugToggleBreakpoint => {
                let path = self
                    .panes
                    .active_tab()
                    .and_then(|tab| self.docs.iter().find(|d| d.id == tab.doc_id()))
                    .and_then(|d| d.path.clone());
                match path {
                    Some(p) => self.debugger_action(debugger::Action::ToggleBreakpoint(p, self.cursor_info.0)),
                    None => self.say("Save this file before adding breakpoints."),
                }
            }
            Action::StopRun => {
                let id = self.run_terminal;
                if let Some(Panel::Term(t)) = self.panels.iter_mut().find(|p| Some(p.id()) == id) {
                    t.send("\x03");
                    self.say("Sent Ctrl+C to the Run terminal");
                } else {
                    self.say("Nothing is running");
                }
            }
            Action::OpenKeybindings => {
                let path = storage::keybindings_path();
                if !path.exists() {
                    let names = [
                        ("Run", topbar::SC_RUN), ("StopRun", topbar::SC_STOP), ("ToggleTerminal", topbar::SC_TERMINAL),
                        ("GoToLineDialog", topbar::SC_GOTO_LINE), ("GoToSymbol", topbar::SC_GOTO_SYMBOL),
                        ("ReopenClosedTab", topbar::SC_REOPEN_TAB), ("FormatDocument", topbar::SC_FORMAT),
                        ("LivePreview", topbar::SC_LIVE_PREVIEW), ("PreviewMarkdown", topbar::SC_PREVIEW),
                        ("Palette", topbar::SC_PALETTE), ("Settings", topbar::SC_SETTINGS), ("ToggleWordWrap", topbar::SC_WRAP),
                    ];
                    let mut obj = serde_json::Map::new();
                    for (n, sc) in names {
                        obj.insert(n.into(), serde_json::Value::String(ctx.format_shortcut(&sc)));
                    }
                    if let Some(dir) = path.parent() {
                        let _ = fs::create_dir_all(dir);
                    }
                    let _ = fs::write(&path, serde_json::to_string_pretty(&obj).unwrap_or_default());
                }
                self.open_path(&path);
                self.say("Edit a shortcut, save, and it applies right away. Delete a line to restore its default.");
            }
            Action::ExportHtml => {
                let Some(doc) = self.docs.get(self.active) else { return };
                let Some(path) = doc.path.clone().filter(|_| doc.lang == crate::highlight::Lang::Markdown) else {
                    self.say("Open a saved Markdown file to export it");
                    return;
                };
                let out = path.with_extension("html");
                let html = mdutil::export_html(&doc.text, &display_name(&path));
                match fs::write(&out, html) {
                    Ok(()) => {
                        self.say(format!("Exported {}", display_name(&out)));
                        let _ = run::open_in_browser(&out);
                    }
                    Err(e) => self.say(format!("Export failed: {e}")),
                }
            }
            Action::GoToLineDialog => {
                self.palette = Some(PaletteState { fresh: true, query: ":".into(), ..Default::default() });
            }
            Action::GoToSymbol => {
                self.palette = Some(PaletteState { fresh: true, query: "@".into(), ..Default::default() });
            }
            Action::OpenRecent(i) => {
                if let Some(p) = self.settings.recent_folders.get(i).cloned() {
                    self.open_folder(Path::new(&p));
                }
            }
            Action::ReopenClosedTab => {
                while let Some(p) = self.closed_tabs.pop() {
                    if p.is_file() {
                        self.open_path(&p);
                        break;
                    }
                }
            }
            Action::FormatDocument => {
                let unit = if self.settings.tab_spaces { " ".repeat(self.settings.tab_width as usize) } else { "\t".to_string() };
                if let Some(doc) = self.docs.get_mut(self.active) { match format::format(doc.lang, &doc.text, &unit) {
                    Some(t) => {
                        doc.text = t;
                        doc.extra.clear();
                        doc.touch();
                        self.say("Document formatted");
                    }
                    None => self.say("Nothing to format (or the file has errors)"),
                } }
            }
            Action::PinTab => {
                if let Some(Tab::Doc(id)) = self.panes.active_tab() {
                    self.toggle_pin(id);
                } else {
                    self.say("Only document tabs can be pinned");
                }
            }
            Action::LivePreview => {
                let Some(doc) = self.docs.get(self.active) else { return };
                if doc.lang != crate::highlight::Lang::Markdown {
                    self.say("Open a Markdown (.md) file to preview it");
                    return;
                }
                let id = doc.id;
                let Some((editor_pane, _)) = self.panes.find_tab(Tab::Doc(id)) else { return };
                if self.panes.find_tab(Tab::Preview(id)).is_none() {
                    self.panes.drop_tab(editor_pane, layout::Zone::Right, Tab::Preview(id));
                }
                // Keep typing in the editor, not in the preview.
                self.panes.focused = editor_pane;
                self.sync_active();
                self.focus_editor = true;
            }
            Action::PreviewMarkdown => {
                let Some(doc) = self.docs.get(self.active) else { return };
                let is_md = doc
                    .path
                    .as_deref()
                    .and_then(|p| p.extension())
                    .is_some_and(|e| matches!(e.to_string_lossy().to_lowercase().as_str(), "md" | "markdown" | "mdx"));
                if !is_md {
                    self.say("Open a Markdown (.md) file to preview it");
                    return;
                }
                let id = doc.id;
                let pane = self
                    .panes
                    .find_tab(Tab::Doc(id))
                    .map(|(p, _)| p)
                    .unwrap_or(self.panes.focused);
                self.panes.show_in(pane, Tab::Preview(id));
                self.sync_active();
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
            Action::Find => self.open_find(ctx, false),
            Action::Replace => self.open_find(ctx, true),
            Action::FindNext => {
                if self.find.open {
                    self.find_step(true, true);
                } else {
                    self.open_find(ctx, false);
                }
            }
            Action::FindPrev => {
                if self.find.open {
                    self.find_step(false, true);
                } else {
                    self.open_find(ctx, false);
                }
            }
            Action::FindInFiles => egui_material3::search::set_expanded(ctx, topbar::SEARCH_ID, true),
            Action::ToggleTheme => self.settings.dark = !self.settings.dark,
            Action::ToggleSyntax => {
                self.settings.syntax_highlighting = !self.settings.syntax_highlighting;
                let on = self.settings.syntax_highlighting;
                self.say(format!("Syntax highlighting {}", if on { "on" } else { "off" }));
            }
            Action::ToggleAutosave => {
                self.settings.autosave = !self.settings.autosave;
                let on = self.settings.autosave;
                self.say(format!("Autosave {}", if on { "on" } else { "off" }));
            }
            Action::FontBigger => self.settings.font_size = (self.settings.font_size + 1.0).min(32.0),
            Action::FontSmaller => self.settings.font_size = (self.settings.font_size - 1.0).max(9.0),
            Action::RefreshExplorer => self.explorer.refresh(),
            Action::Settings => self.dialog = Some(Dialog::Settings),
            Action::Palette => {
                self.palette = Some(PaletteState {
                    fresh: true,
                    ..Default::default()
                })
            }
            Action::GoToLine(n) => {
                if let Some(doc) = self.docs.get_mut(self.active) {
                    let at = editor::line_start_char(&doc.text, n.saturating_sub(1));
                    doc.jump = Some(Jump {
                        start: at,
                        end: at,
                        select: true,
                        focus: true,
                    });
                }
            }
            Action::About => {
                self.settings_tab = SettingsTab::About;
                self.dialog = Some(Dialog::Settings);
            }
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
                        select: true,
                        focus: true,
                    });
                }
                // Picking a suggestion copies its title into the field; keep the query.
                self.search.restore_query();
            }
        }
        self.apply_settings(ctx);
    }

    fn shortcuts(&self, ctx: &egui::Context) -> Vec<Action> {
        // More specific shortcuts first (Ctrl+Shift+S before Ctrl+S).
        let table = [
            (topbar::SC_PREVIEW, Action::PreviewMarkdown),
            (topbar::SC_LIVE_PREVIEW, Action::LivePreview),
            (topbar::SC_GOTO_LINE, Action::GoToLineDialog),
            (topbar::SC_GOTO_SYMBOL, Action::GoToSymbol),
            (topbar::SC_COMPLETION, Action::LspCompletion),
            (topbar::SC_LSP_DEFINITION, Action::LspDefinition),
            (topbar::SC_LSP_REFERENCES, Action::LspReferences),
            (topbar::SC_REOPEN_TAB, Action::ReopenClosedTab),
            (topbar::SC_FORMAT, Action::FormatDocument),
            (topbar::SC_RUN, Action::Run),
            (topbar::SC_STOP, Action::StopRun),
            (topbar::SC_TERMINAL, Action::ToggleTerminal),
            (topbar::SC_PALETTE, Action::Palette),
            (topbar::SC_FIND_FILES, Action::FindInFiles),
            (topbar::SC_SAVE_AS, Action::SaveAs),
            (topbar::SC_OPEN_FOLDER, Action::OpenFolder),
            (topbar::SC_FIND_PREV, Action::FindPrev),
            (topbar::SC_FIND_NEXT, Action::FindNext),
            (topbar::SC_SAVE, Action::Save),
            (topbar::SC_NEW, Action::NewFile),
            (topbar::SC_OPEN, Action::OpenFile),
            (topbar::SC_CLOSE, Action::CloseTab),
            (topbar::SC_QUIT, Action::Quit),
            (topbar::SC_FIND, Action::Find),
            (topbar::SC_REPLACE, Action::Replace),
            (topbar::SC_SETTINGS, Action::Settings),
            (topbar::SC_WRAP, Action::ToggleWordWrap),
        ];
        let keymap = &self.keymap;
        let mut out = Vec::new();
        ctx.input_mut(|i| {
            let mut alt_used = false;
            for (sc, action) in table {
                let sc = keymap.get(&format!("{action:?}")).copied().unwrap_or(sc);
                if i.consume_shortcut(&sc) {
                    alt_used |= sc.modifiers.alt;
                    out.push(action);
                }
            }
            // Alt+letter also delivers the letter as text; don't type it.
            if alt_used && !cfg!(target_os = "macos") {
                i.events.retain(|e| !matches!(e, egui::Event::Text(_)));
            }
        });
        out
    }
}

/// Cherry-blossom petals drifting down over `rect` (deterministic in `t`).
fn draw_petals(ui: &egui::Ui, rect: Rect, t: f32) {
    let painter = ui.painter().with_clip_rect(rect);
    let hash = |i: usize, k: u32| -> f32 {
        let mut x = (i as u32).wrapping_mul(2_654_435_761).wrapping_add(k.wrapping_mul(40_503));
        x ^= x >> 15;
        x = x.wrapping_mul(2_246_822_519);
        x ^= x >> 13;
        (x & 0xFFFF) as f32 / 65536.0
    };
    let colors = [
        Color32::from_rgb(0xF9, 0xA8, 0xC4),
        Color32::from_rgb(0xFB, 0xC4, 0xD6),
        Color32::from_rgb(0xF0, 0x80, 0xAC),
    ];
    let travel = rect.height() + 60.0;
    for i in 0..38 {
        let size = 5.0 + hash(i, 1) * 8.0;
        let speed = 20.0 + hash(i, 2) * 34.0;
        let phase = hash(i, 3);
        let sway = 16.0 + hash(i, 5) * 40.0;
        let freq = 0.5 + hash(i, 6) * 0.9;
        let y = rect.top() - 30.0 + (t * speed + phase * travel).rem_euclid(travel);
        let drift = (y - rect.top()) * 0.10;
        let x = rect.left()
            + (hash(i, 4) * rect.width() + (t * freq + phase * std::f32::consts::TAU).sin() * sway + drift)
                .rem_euclid(rect.width());
        let flip = (t * (1.0 + hash(i, 9)) + phase * 9.0).cos().abs() * 0.7 + 0.3;
        let angle = hash(i, 7) * std::f32::consts::TAU + t * (hash(i, 8) - 0.5) * 2.4;
        let (sa, ca) = angle.sin_cos();
        let pts: Vec<egui::Pos2> = (0..14)
            .map(|k| {
                let a = k as f32 / 14.0 * std::f32::consts::TAU;
                // A slightly pointed ellipse, squashed as the petal "flips".
                let r = 1.0 + 0.22 * a.cos();
                let (px, py) = (a.cos() * size * flip * r, a.sin() * size * 0.62);
                egui::pos2(x + px * ca - py * sa, y + px * sa + py * ca)
            })
            .collect();
        let base = colors[(hash(i, 10) * 3.0) as usize % 3];
        let alpha = 0.55 + hash(i, 11) * 0.4;
        painter.add(egui::Shape::convex_polygon(pts, base.gamma_multiply(alpha), egui::Stroke::NONE));
    }
}

/// Keeps an editor and its live preview scrolled to the same place.
#[derive(Default)]
struct ScrollSync {
    e_frac: f32,
    e_max: f32,
    p_frac: f32,
    p_max: f32,
    /// A scroll position (from the editor?, fraction) the other side has yet to follow.
    pending: Option<(bool, f32)>,
}

/// Reads keybindings.json: {"Run": "F5", "ToggleTerminal": "Ctrl+`"}. Bad lines are skipped.
fn load_keymap() -> HashMap<String, egui::KeyboardShortcut> {
    let Ok(text) = fs::read_to_string(storage::keybindings_path()) else { return HashMap::new() };
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&text) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter_map(|(k, v)| Some((k, topbar::parse_shortcut(v.as_str()?)?)))
        .collect()
}

fn collect_media(n: &storage::SessionNode, out: &mut Vec<String>) {
    match n {
        storage::SessionNode::Pane { tabs, .. } => {
            for t in tabs {
                if let storage::SessionTab::Media(p) = t {
                    out.push(p.clone());
                }
            }
        }
        storage::SessionNode::Split { a, b, .. } => {
            collect_media(a, out);
            collect_media(b, out);
        }
    }
}

fn canon(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Same file, even through symlinks or `..` (the file need not exist any more).
fn same_file(a: &Path, b: &Path) -> bool {
    a == b || canon(a) == canon(b)
}

fn same_file_under(root: &Path, p: &Path) -> bool {
    canon(p).starts_with(canon(root))
}

fn first_leaf(n: &Node) -> PaneId {
    match n {
        Node::Leaf(i) => *i,
        Node::Split { a, .. } => first_leaf(a),
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn word_start(text: &str, cursor: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut start = cursor.min(chars.len());
    while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }
    start
}

fn char_to_byte(text: &str, idx: usize) -> usize {
    text.char_indices().nth(idx).map_or(text.len(), |(byte, _)| byte)
}

fn lsp_position_to_byte(text: &str, pos: &serde_json::Value) -> Option<usize> {
    let line = pos.get("line")?.as_u64()? as usize;
    let units = pos.get("character")?.as_u64()? as usize;
    let mut start = 0usize;
    for _ in 0..line {
        start = text[start..].find('\n')? + start + 1;
    }
    let end = text[start..].find('\n').map_or(text.len(), |n| start + n);
    let mut count = 0usize;
    for (offset, ch) in text[start..end].char_indices() {
        let next = count + ch.len_utf16();
        if units < next {
            return Some(start + offset);
        }
        count = next;
    }
    Some(end)
}

fn lsp_position_to_char(text: &str, pos: &serde_json::Value) -> usize {
    let Some(byte) = lsp_position_to_byte(text, pos) else { return 0 };
    text[..byte].chars().count()
}

/// Applies `TextEdit`s whose ranges all refer to `text` as it is now.
fn apply_lsp_edits(text: &str, edits: &[serde_json::Value]) -> String {
    let mut edits: Vec<_> = edits
        .iter()
        .filter_map(|edit| {
            let range = edit.get("range")?;
            let start = lsp_position_to_byte(text, range.get("start")?)?;
            let end = lsp_position_to_byte(text, range.get("end")?)?;
            let replacement = edit.get("newText")?.as_str()?;
            (start <= end).then_some((start, end, replacement))
        })
        .collect();
    // Back to front. Several inserts at one spot keep the server's order, so
    // the last of them is applied first.
    edits.reverse();
    edits.sort_by_key(|&(start, end, _)| std::cmp::Reverse((start, end)));
    let mut out = text.to_owned();
    for (start, end, replacement) in edits {
        out.replace_range(start..end, replacement);
    }
    out
}

fn lsp_content_text(value: &serde_json::Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    if let Some(text) = value.get("value").and_then(serde_json::Value::as_str) {
        return text.to_owned();
    }
    value
        .as_array()
        .map(|items| items.iter().map(lsp_content_text).collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

// ----------------------------------------------------------------- UI pieces

impl App {
    fn lsp_action(&mut self, kind: LspRequestKind) {
        if !self.settings.lsp_enabled {
            self.say("Language server support is disabled in Settings.");
            return;
        }
        let Some(tab) = self.panes.active_tab() else {
            self.say("Open a code file first.");
            return;
        };
        let Some(doc) = self.docs.iter().find(|d| d.id == tab.doc_id()) else {
            self.say("Open a code file first.");
            return;
        };
        let Some(path) = doc.path.clone() else {
            self.say("Save this file before using language server features.");
            return;
        };
        let root = self
            .explorer
            .root
            .clone()
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let lang = lsp::server_lang(doc.lang);
        let doc_id = doc.id;
        let rev = doc.rev;
        let cursor = doc.cursor_char.min(doc.text.chars().count());
        self.lsp.sync_document(
            &root,
            &path,
            lang,
            &doc.text,
            doc.rev,
            &self.settings.lsp_server_command,
        );

        let (method, params, request_kind, start, end) = match kind {
            LspRequestKind::Completion => {
                let start = word_start(&doc.text, cursor);
                (
                    "textDocument/completion",
                    lsp::text_document_position(&path, &doc.text, cursor),
                    kind,
                    start,
                    cursor,
                )
            }
            LspRequestKind::Hover => (
                "textDocument/hover",
                lsp::text_document_position(&path, &doc.text, cursor),
                kind,
                cursor,
                cursor,
            ),
            LspRequestKind::Definition => (
                "textDocument/definition",
                lsp::text_document_position(&path, &doc.text, cursor),
                kind,
                cursor,
                cursor,
            ),
            LspRequestKind::References => {
                let mut params = lsp::text_document_position(&path, &doc.text, cursor);
                params["context"] = serde_json::json!({"includeDeclaration": true});
                ("textDocument/references", params, kind, cursor, cursor)
            }
            LspRequestKind::Format => (
                "textDocument/formatting",
                serde_json::json!({
                    "textDocument": {"uri": lsp::file_uri(&path)},
                    "options": {
                        "tabSize": self.settings.tab_width,
                        "insertSpaces": self.settings.tab_spaces
                    }
                }),
                kind,
                cursor,
                cursor,
            ),
        };
        match self.lsp.request(&root, lang, method, params) {
            Ok(id) => {
                self.lsp_requests.insert(
                    (root, lang, id),
                    LspRequestContext { kind: request_kind, doc_id, rev, start, end },
                );
            }
            Err(error) => self.say(error),
        }
    }

    /// The server's problems for a document, placed in its current text.
    fn lsp_marks_for(&mut self, index: usize) -> Arc<Vec<lsp::Mark>> {
        let d = &self.docs[index];
        if let Some((rev, generation, marks)) = self.lsp_marks.get(&d.id) {
            if *rev == d.rev && *generation == self.lsp_diags_gen {
                return marks.clone();
            }
        }
        let diags = d
            .path
            .as_deref()
            .filter(|_| self.settings.lsp_enabled && !self.lsp_diags.is_empty())
            .and_then(|p| self.lsp_diags.get(&lsp::diag_key(p)));
        let marks = Arc::new(diags.map_or_else(Vec::new, |v| lsp::marks(&d.text, v)));
        self.lsp_marks.insert(d.id, (d.rev, self.lsp_diags_gen, marks.clone()));
        marks
    }

    fn clear_diagnostics(&mut self) {
        if !self.lsp_diags.is_empty() {
            self.lsp_diags.clear();
            self.lsp_diags_gen += 1;
        }
    }

    fn lsp_tick(&mut self) {
        for event in self.lsp.poll() {
            if event.method.as_deref() == Some("textDocument/publishDiagnostics") {
                if let Some((path, diags)) = event.params.as_ref().and_then(lsp::parse_diagnostics) {
                    if diags.is_empty() {
                        self.lsp_diags.remove(&path);
                    } else {
                        self.lsp_diags.insert(path, diags);
                    }
                    self.lsp_diags_gen += 1;
                }
                continue;
            }
            let Some(id) = event.id else { continue };
            let Some(context) = self.lsp_requests.remove(&(event.root.clone(), event.lang, id)) else { continue };
            if let Some(error) = event.error {
                self.say(format!("Language server: {error}"));
                continue;
            }
            let result = event.result.unwrap_or(serde_json::Value::Null);
            // Positions in the answer refer to the text we sent. If it has
            // changed since, applying them would corrupt it.
            let stale = !self.docs.iter().any(|d| d.id == context.doc_id && d.rev == context.rev);
            if stale && matches!(context.kind, LspRequestKind::Completion | LspRequestKind::Format) {
                self.say("The file changed, so the language server's answer was dropped. Try again.");
                continue;
            }
            match context.kind {
                LspRequestKind::Completion => {
                    let items = result
                        .as_array()
                        .or_else(|| result.get("items").and_then(serde_json::Value::as_array))
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| {
                                    let label = item.get("label")?.as_str()?.to_owned();
                                    let insert = item
                                        .get("textEdit")
                                        .and_then(|edit| edit.get("newText"))
                                        .and_then(serde_json::Value::as_str)
                                        .or_else(|| item.get("insertText").and_then(serde_json::Value::as_str))
                                        .unwrap_or(&label)
                                        .to_owned();
                                    Some(CompletionItem { label, insert })
                                })
                                .take(100)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if !items.is_empty() {
                        self.lsp_completion = Some(CompletionPopup {
                            doc_id: context.doc_id,
                            rev: context.rev,
                            start: context.start,
                            end: context.end,
                            items,
                        });
                    } else {
                        self.say("No language server completions.");
                    }
                }
                LspRequestKind::Hover => {
                    let text = result
                        .get("contents")
                        .map(lsp_content_text)
                        .unwrap_or_default();
                    self.lsp_info = (!text.trim().is_empty()).then_some(text);
                }
                LspRequestKind::Definition => {
                    if let Some(location) = result.as_array().and_then(|a| a.first()).or(Some(&result)) {
                        if let Some(uri) = location.get("uri").or_else(|| location.get("targetUri")).and_then(serde_json::Value::as_str) {
                            let range = location
                                .get("targetSelectionRange")
                                .or_else(|| location.get("range"));
                            if let Some(path) = lsp::path_from_uri(uri) {
                                let pos = range.and_then(|r| r.get("start")).cloned();
                                let path = self
                                    .docs
                                    .iter()
                                    .find_map(|d| d.path.clone().filter(|p| same_file(p, &path)))
                                    .unwrap_or(path);
                                self.open_path(&path);
                                if let Some(index) = self.docs.iter().position(|d| d.path.as_deref() == Some(path.as_path())) {
                                    let cursor = pos
                                        .as_ref()
                                        .map(|p| lsp_position_to_char(&self.docs[index].text, p))
                                        .unwrap_or(0);
                                    self.docs[index].jump = Some(Jump {
                                        start: cursor,
                                        end: cursor,
                                        select: true,
                                        focus: true,
                                    });
                                }
                            }
                        } else {
                            self.say("No definition found.");
                        }
                    }
                }
                LspRequestKind::References => {
                    let count = result.as_array().map_or(0, Vec::len);
                    self.say(format!("{count} reference{}", if count == 1 { "" } else { "s" }));
                }
                LspRequestKind::Format => {
                    if let Some(edits) = result.as_array() {
                        if let Some(index) = self.docs.iter().position(|d| d.id == context.doc_id) {
                            let text = &self.docs[index].text;
                            let updated = apply_lsp_edits(text, edits);
                            self.docs[index].text = updated;
                            self.docs[index].touch();
                        }
                    }
                }
            }
        }
    }

    fn discord_tick(&mut self) {
        if !self.settings.discord_rpc {
            self.discord_rpc = None;
            return;
        }
        let workspace = self
            .explorer
            .root
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "No workspace".into());
        let (file, language) = match self.panes.active_tab() {
            Some(Tab::Media(id)) => self
                .media
                .iter()
                .find(|m| m.id == id)
                .map(|m| {
                    let kind = match m.kind {
                        media::MediaKind::Image => "Image",
                        media::MediaKind::Audio => "Audio",
                    };
                    (format!("{kind}: {}", m.name()), kind.to_owned())
                })
                .unwrap_or_else(|| ("".into(), "Welcome Screen".into())),
            Some(Tab::Doc(id) | Tab::Preview(id)) => self
                .docs
                .iter()
                .find(|d| d.id == id)
                .map(|d| (d.name(), d.lang.name().to_owned()))
                .unwrap_or_else(|| ("".into(), "Welcome Screen".into())),
            Some(Tab::Panel(_)) | None => ("".into(), "Welcome Screen".into()),
        };
        let presence = self.discord_rpc.get_or_insert_with(Presence::new);
        presence.update(&workspace, &file, &language);
        let error = presence.poll_error();
        if let Some(error) = error {
            self.say(error);
        }
    }

    fn completion_ui(&mut self, ctx: &egui::Context) {
        let Some(popup) = self.lsp_completion.take() else { return };
        // Typing (or a reload) makes the popup's positions meaningless.
        if !self.docs.iter().any(|d| d.id == popup.doc_id && d.rev == popup.rev) {
            return;
        }
        let mut open = true;
        let mut chosen = None;
        egui::Window::new("Completions")
            .collapsible(false)
            .resizable(true)
            .default_width(420.0)
            .open(&mut open)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for item in popup.items.iter().take(40) {
                        if ui.selectable_label(false, &item.label).clicked() {
                            chosen = Some(item.insert.clone());
                        }
                    }
                });
            });
        if let Some(insert) = chosen {
            if let Some(index) = self.docs.iter().position(|d| d.id == popup.doc_id) {
                let text = &mut self.docs[index].text;
                let start = char_to_byte(text, popup.start);
                let end = char_to_byte(text, popup.end);
                if start <= end {
                    text.replace_range(start..end, &insert);
                    let cursor = popup.start + insert.chars().count();
                    self.docs[index].touch();
                    self.docs[index].jump = Some(Jump { start: cursor, end: cursor, select: true, focus: true });
                }
            }
        } else if open {
            self.lsp_completion = Some(popup);
        }
    }

    fn workspace_search_action(&mut self, action: workspace_search::Action) {
        match action {
            workspace_search::Action::Open(path) => self.open_path(&path),
            workspace_search::Action::Ignore(hit) => self.workspace_search.ignore(&hit),
            workspace_search::Action::Replace(hit) => {
                let Some(replacement) = self.workspace_search.replacement_for(&hit.matched) else {
                    self.say("Could not build the regular expression replacement.");
                    return;
                };
                if let Some(index) = self.docs.iter().position(|d| d.path.as_deref() == Some(hit.path.as_path())) {
                    if self.docs[index].text.get(hit.start..hit.end) != Some(hit.matched.as_str()) {
                        self.say("That search result is out of date; refresh the search and try again.");
                    } else {
                        let was_dirty = self.docs[index].dirty;
                        self.docs[index].text.replace_range(hit.start..hit.end, &replacement);
                        self.docs[index].touch();
                        if !was_dirty {
                            self.save_doc(index);
                        }
                        self.workspace_search.remove(&hit);
                        self.workspace_search.clear_ignored_for(&hit.path);
                    }
                } else {
                    match fs::read_to_string(&hit.path) {
                        Ok(mut text) if text.get(hit.start..hit.end) == Some(hit.matched.as_str()) => {
                            text.replace_range(hit.start..hit.end, &replacement);
                            match fsutil::write_atomic(&hit.path, text.as_bytes()) {
                                Ok(()) => {
                                    self.git.poke();
                                    self.workspace_search.remove(&hit);
                                    self.workspace_search.clear_ignored_for(&hit.path);
                                }
                                Err(e) => self.say(format!("Could not replace in {}: {e}", display_name(&hit.path))),
                            }
                        }
                        Ok(_) => self.say("That search result is out of date; refresh the search and try again."),
                        Err(e) => self.say(format!("Could not read {}: {e}", display_name(&hit.path))),
                    }
                }
                self.request_workspace_search_scan();
            }
            workspace_search::Action::ReplaceAll(hits) => self.workspace_search_replace_all(hits),
        }
    }

    fn request_workspace_search_scan(&mut self) {
        self.workspace_search.request_scan(
            self.explorer.root.clone(),
            &self.explorer.files,
            &self.docs,
            true,
        );
    }

    fn workspace_search_replace_all(&mut self, hits: Vec<workspace_search::Match>) {
        let mut grouped: HashMap<PathBuf, Vec<workspace_search::Match>> = HashMap::new();
        for hit in hits {
            grouped.entry(hit.path.clone()).or_default().push(hit);
        }
        for (path, hits) in grouped {
            if let Some(index) = self.docs.iter().position(|d| d.path.as_deref() == Some(path.as_path())) {
                let was_dirty = self.docs[index].dirty;
                let Some(updated) = apply_search_replacements(
                    &self.docs[index].text,
                    &hits,
                    &self.workspace_search,
                ) else {
                    self.say(format!("Search results in {} are out of date; refresh and try again.", display_name(&path)));
                    continue;
                };
                self.docs[index].text = updated;
                self.docs[index].touch();
                if !was_dirty {
                    self.save_doc(index);
                }
            } else {
                let text = match fs::read_to_string(&path) {
                    Ok(text) => text,
                    Err(error) => {
                        self.say(format!("Could not read {}: {error}", display_name(&path)));
                        continue;
                    }
                };
                let Some(updated) =
                    apply_search_replacements(&text, &hits, &self.workspace_search)
                else {
                    self.say(format!("Search results in {} are out of date; refresh and try again.", display_name(&path)));
                    continue;
                };
                if let Err(error) = fsutil::write_atomic(&path, updated.as_bytes()) {
                    self.say(format!("Could not replace in {}: {error}", display_name(&path)));
                    continue;
                }
                self.git.poke();
            }
            self.workspace_search.clear_ignored_for(&path);
        }
        self.request_workspace_search_scan();
    }

    fn debugger_action(&mut self, action: debugger::Action) {
        if matches!(action, debugger::Action::Start) {
            let Some(tab) = self.panes.active_tab() else {
                self.say("Open a runnable source file before starting the debugger.");
                return;
            };
            let Some(doc) = self.docs.iter().find(|d| d.id == tab.doc_id()) else {
                self.say("Open a runnable source file before starting the debugger.");
                return;
            };
            let Some(path) = doc.path.clone() else {
                self.say("Save this file before starting the debugger.");
                return;
            };
            let root = self
                .explorer
                .root
                .clone()
                .or_else(|| path.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."));
            if let Err(error) = self.debugger.start(
                &self.settings.debug_adapter_command,
                &self.settings.debug_launch_config,
                &root,
                &path,
                doc.lang,
            ) {
                self.say(error);
            }
            return;
        }
        if let debugger::Action::Goto(path, line) = &action {
            self.open_path(path);
            if let Some(d) = self.docs.iter_mut().find(|d| d.path.as_ref() == Some(path)) {
                let at = d.text.split_inclusive('\n').take(line - 1).map(|l| l.chars().count()).sum();
                d.jump = Some(Jump { start: at, end: at, select: true, focus: true });
            }
            return;
        }
        if let Err(error) = self.debugger.action(action) {
            self.say(error);
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut actions: Vec<Action> = Vec::new();

        ui.add_space(6.0);
        let header_w = ui.available_width();
        ui.allocate_ui_with_layout(
            vec2(header_w, 38.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add_space(4.0);
                for (tab, icon, tip) in [
                    (SideTab::Explorer, "folder", "Explorer"),
                    (SideTab::Search, "search", "Search and Replace"),
                    (SideTab::Debug, "bug_report", "Run and Debug"),
                    (SideTab::Git, "fork_right", "Source Control (Git)"),
                ] {
                    let (rect, resp) = ui.allocate_exact_size(vec2(42.0, 34.0), Sense::click());
                    let sel = self.side_tab == tab;
                    if sel {
                        ui.painter().rect_filled(
                            rect,
                            10.0,
                            theme::color(&ctx, ColorRole::PrimaryContainer).gamma_multiply(0.55),
                        );
                    } else if resp.hovered() {
                        ui.painter()
                            .rect_filled(rect, 10.0, theme::color(&ctx, ColorRole::SurfaceContainerHighest));
                    }
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        material_symbol_text(icon),
                        FontId::proportional(22.0),
                        theme::color(&ctx, if sel { ColorRole::OnSurface } else { ColorRole::OnSurfaceVariant }),
                    );
                    if resp.on_hover_text(tip).clicked() {
                        self.side_tab = tab;
                    }
                }
            },
        );
        ui.add_space(2.0);

        if self.side_tab == SideTab::Git {
            let has_dir = self.git_dir().is_some();
            let acts = gitview::ui(ui, &mut self.git, has_dir);
            for a in acts {
                self.git_act(&ctx, a);
            }
            return;
        }

        if self.side_tab == SideTab::Debug {
            let current = self
                .panes
                .active_tab()
                .and_then(|tab| self.docs.iter().find(|d| d.id == tab.doc_id()))
                .and_then(|d| Some((d.path.clone()?, self.cursor_info.0)));
            let actions = self.debugger.ui(ui, current.as_ref().map(|(p, l)| (p.as_path(), *l)));
            for action in actions {
                self.debugger_action(action);
            }
            return;
        }

        if self.side_tab == SideTab::Search {
            if self.explorer.root.is_none() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    ui.label("Open a folder to search its files.");
                });
                return;
            }
            self.workspace_search.poll();
            let (search_actions, rescan) = self.workspace_search.show(ui);
            self.workspace_search.request_scan(
                self.explorer.root.clone(),
                &self.explorer.files,
                &self.docs,
                rescan,
            );
            if self.workspace_search.scanning {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            for action in search_actions {
                self.workspace_search_action(action);
            }
            return;
        }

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
            let out = self.explorer.ui(ui);
            if let Some(clicked) = out.clicked {
                if ui.input(|i| i.modifiers.alt) {
                    self.open_split(&clicked);
                } else {
                    self.open_path(&clicked);
                }
            }
            if let Some((pos, target)) = out.context {
                let is_dir = target.as_deref().is_some_and(Path::is_dir);
                let is_root = target.is_some() && target.as_ref() == self.explorer.root.as_ref();
                self.tree_menu = Some(TreeMenu { pos, target, is_dir, is_root });
            }
            if let Some((src, dst)) = out.moved {
                self.move_path(&src, &dst);
            }
        }

        for a in actions {
            self.handle(&ctx, a);
        }
    }

    fn branch_menu_ui(&mut self, ctx: &egui::Context) {
        let Some(anchor) = self.branch_menu else { return };
        let branches = self.git.snap.branches.clone();
        let current = self.git.snap.branch.clone();
        let mut open = true;
        let mut menu = MaterialMenu::new(Id::unique("kiria_branch_menu"), &mut open).anchor_rect(anchor);
        for b in &branches {
            let icon = if *b == current { "check" } else { "fork_right" };
            menu = menu.item(menu_item(b.as_str()).leading_icon(icon));
        }
        menu = menu.divider().item(menu_item("New Branch…").leading_icon("add"));
        let resp = menu.show(ctx);
        if let Some(idx) = resp.activated {
            self.branch_menu = None;
            if idx < branches.len() {
                if branches[idx] != current {
                    self.git_act(ctx, GitAct::SwitchBranch(branches[idx].clone()));
                }
            } else {
                self.git_act(ctx, GitAct::NewBranch);
            }
        } else if !open {
            self.branch_menu = None;
        }
    }

    fn tree_menu_ui(&mut self, ctx: &egui::Context) {
        let Some(m) = &self.tree_menu else { return };
        let (pos, target, is_dir, is_root) = (m.pos, m.target.clone(), m.is_dir, m.is_root);
        let root = self.explorer.root.clone();

        type E = Option<(&'static str, &'static str, TreeAct)>;
        let mut spec: Vec<E> = Vec::new();
        match (&target, is_dir) {
            (Some(t), true) => {
                spec.push(Some(("New File…", "note_add", TreeAct::NewFile(t.clone()))));
                spec.push(Some(("New Folder…", "create_new_folder", TreeAct::NewFolder(t.clone()))));
                if !is_root {
                    spec.push(None);
                    spec.push(Some(("Rename…", "drive_file_rename_outline", TreeAct::Rename(t.clone()))));
                    spec.push(Some(("Move to Trash", "delete", TreeAct::Delete(t.clone()))));
                }
                spec.push(None);
                spec.push(Some(("Copy Path", "content_copy", TreeAct::CopyPath(t.clone()))));
                spec.push(Some(("Copy Relative Path", "content_copy", TreeAct::CopyRelPath(t.clone()))));
                spec.push(Some(("Refresh", "refresh", TreeAct::Refresh)));
            }
            (Some(t), false) => {
                spec.push(Some(("Open", "file_open", TreeAct::Open(t.clone()))));
                spec.push(None);
                spec.push(Some(("Rename…", "drive_file_rename_outline", TreeAct::Rename(t.clone()))));
                spec.push(Some(("Move to Trash", "delete", TreeAct::Delete(t.clone()))));
                spec.push(None);
                spec.push(Some(("Copy Path", "content_copy", TreeAct::CopyPath(t.clone()))));
                spec.push(Some(("Copy Relative Path", "content_copy", TreeAct::CopyRelPath(t.clone()))));
            }
            (None, _) => {
                if let Some(r) = root {
                    spec.push(Some(("New File…", "note_add", TreeAct::NewFile(r.clone()))));
                    spec.push(Some(("New Folder…", "create_new_folder", TreeAct::NewFolder(r))));
                    spec.push(None);
                }
                spec.push(Some(("Refresh", "refresh", TreeAct::Refresh)));
            }
        }

        let mut open = true;
        let mut menu = MaterialMenu::new(Id::unique("kiria_tree_menu"), &mut open)
            .anchor_rect(Rect::from_min_size(pos, vec2(1.0, 1.0)));
        for e in &spec {
            menu = match e {
                None => menu.divider(),
                Some((label, icon, _)) => menu.item(menu_item(*label).leading_icon(*icon)),
            };
        }
        let resp = menu.show(ctx);
        if let Some(idx) = resp.activated {
            self.tree_menu = None;
            if let Some(Some((_, _, act))) = spec.get(idx) {
                self.handle_tree(ctx, act.clone());
            }
        } else if !open {
            self.tree_menu = None;
        }
    }

    // ------------------------------------------------------------------ panes

    fn tab_title(&self, tab: Tab) -> (String, bool) {
        if let Tab::Media(id) = tab {
            return (self.media.iter().find(|m| m.id == id).map(|m| m.name()).unwrap_or_default(), false);
        }
        if let Tab::Panel(id) = tab {
            return (self.panels.iter().find(|p| p.id() == id).map(|p| p.title()).unwrap_or_default(), false);
        }
        let doc = self.docs.iter().find(|d| d.id == tab.doc_id());
        let name = doc.map(|d| d.name()).unwrap_or_default();
        match tab {
            Tab::Media(_) | Tab::Panel(_) => (name, false),
            Tab::Doc(_) => (name, doc.is_some_and(|d| d.dirty)),
            Tab::Preview(_) => (format!("Preview: {name}"), false),
        }
    }

    fn tab_strip(&mut self, ui: &mut egui::Ui, pid: PaneId, focused: bool) {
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
        let Some(pane) = self.panes.pane(pid) else { return };
        let active_i = pane.active;
        let tabs: Vec<(Tab, String, bool)> = pane
            .tabs
            .iter()
            .map(|t| {
                let (name, dirty) = self.tab_title(*t);
                (*t, name, dirty)
            })
            .collect();

        // Markdown preview button for the active document.
        let active_md = tabs.get(active_i).is_some_and(|(t, _, _)| {
            matches!(t, Tab::Doc(_))
                && self
                    .docs
                    .iter()
                    .find(|d| d.id == t.doc_id())
                    .and_then(|d| d.path.as_deref())
                    .and_then(|p| p.extension())
                    .is_some_and(|e| matches!(e.to_string_lossy().to_lowercase().as_str(), "md" | "markdown" | "mdx"))
        });
        let reserve = if active_md { 80.0 } else { 0.0 };

        let font = FontId::proportional(13.5);
        let icon_font = FontId::proportional(16.0);
        let n = tabs.len().max(1) as f32;
        let max_each = ((strip.width() - reserve) / n).min(220.0);

        let mut select = None;
        let mut close = None;
        let mut toggle_pin: Option<Tab> = None;
        let mut drag_start = None;
        let mut x = strip.left();
        for (i, (tab_ref, name, dirty)) in tabs.iter().enumerate() {
            let preview = matches!(tab_ref, Tab::Preview(_));
            let media_icon = match tab_ref {
                Tab::Panel(id) => self.panels.iter().find(|p| p.id() == *id).map(|p| p.icon()),
                Tab::Media(id) => self
                    .media
                    .iter()
                    .find(|m| m.id == *id)
                    .map(|m| if m.kind == media::MediaKind::Audio { "audio_file" } else { "image" }),
                _ => None,
            };
            let is_pinned = matches!(tab_ref, Tab::Doc(d) if self.pinned.contains(d));
            let label = if is_pinned {
                format!("{}  {name}", material_symbol_text("push_pin"))
            } else if let Some(icon) = media_icon {
                format!("{}  {name}", material_symbol_text(icon))
            } else if preview {
                format!("{}  {name}", material_symbol_text("visibility"))
            } else {
                name.clone()
            };
            let galley = ui
                .painter()
                .layout_no_wrap(label.clone(), font.clone(), Color32::WHITE);
            let natural = galley.size().x + 12.0 + 12.0 + 26.0;
            let w = natural.min(max_each);
            let rect = Rect::from_min_size(egui::pos2(x, strip.top()), vec2(w, strip_h));
            x += w;

            let active = i == active_i;
            let id = Id::unique(("kiria_tab", pid, tab_ref.doc_id(), preview));
            let tab = ui.interact(rect, id, Sense::click_and_drag());
            let close_rect = Rect::from_center_size(
                egui::pos2(rect.right() - 16.0, rect.center().y),
                vec2(22.0, 22.0),
            );
            let close_resp = ui.interact(close_rect, id.with("close"), Sense::click());

            let painter = ui.painter();
            if active {
                painter.rect_filled(rect, 0.0, c(ColorRole::SurfaceContainerLowest));
                let bar = if focused { c(ColorRole::Primary) } else { c(ColorRole::Outline) };
                painter.rect_filled(Rect::from_min_size(rect.min, vec2(rect.width(), 2.0)), 0.0, bar);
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
            if is_pinned {
                painter.text(
                    close_rect.center(),
                    Align2::CENTER_CENTER,
                    material_symbol_text(if close_resp.hovered() { "keep_off" } else { "push_pin" }),
                    icon_font.clone(),
                    if *dirty { c(ColorRole::Primary) } else { text_color },
                );
            } else if *dirty && !(tab.hovered() || close_resp.hovered()) {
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

            if tab.drag_started() && !close_resp.is_pointer_button_down_on() {
                drag_start = Some(*tab_ref);
            }
            if tab.secondary_clicked() || (is_pinned && close_resp.clicked()) {
                toggle_pin = Some(*tab_ref);
            } else if close_resp.clicked() || tab.middle_clicked() {
                close = Some(*tab_ref);
            } else if tab.clicked() {
                select = Some(i);
            }
        }

        if active_md {
            let rect = Rect::from_center_size(
                egui::pos2(strip.right() - 58.0, strip.center().y),
                vec2(32.0, 28.0),
            );
            let resp = ui.interact(rect, Id::unique(("kiria_live_btn", pid)), Sense::click());
            if resp.hovered() {
                ui.painter()
                    .rect_filled(rect, 14.0, c(ColorRole::OnSurface).gamma_multiply(0.12));
            }
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                material_symbol_text("vertical_split"),
                FontId::proportional(19.0),
                c(ColorRole::OnSurfaceVariant),
            );
            if resp.on_hover_text("Split live preview (Ctrl+Alt+M)").clicked() {
                self.panes.focused = pid;
                self.sync_active();
                self.queued.push(Action::LivePreview);
            }
            let rect = Rect::from_center_size(
                egui::pos2(strip.right() - 22.0, strip.center().y),
                vec2(32.0, 28.0),
            );
            let resp = ui.interact(rect, Id::unique(("kiria_md_btn", pid)), Sense::click());
            if resp.hovered() {
                ui.painter()
                    .rect_filled(rect, 14.0, c(ColorRole::OnSurface).gamma_multiply(0.12));
            }
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                material_symbol_text("visibility"),
                FontId::proportional(19.0),
                c(ColorRole::OnSurfaceVariant),
            );
            if resp.on_hover_text("Open Markdown preview (Ctrl+Shift+M)").clicked() {
                self.panes.focused = pid;
                self.sync_active();
                self.queued.push(Action::PreviewMarkdown);
            }
        }

        if let Some(t) = drag_start {
            self.drag = Some(DragTab { tab: t, from: pid });
        }
        if let Some(Tab::Doc(id)) = toggle_pin {
            self.toggle_pin(id);
        }
        if let Some(t) = close {
            self.pending_close.push(t);
            ui.ctx().request_repaint();
        } else if let Some(i) = select {
            if let Some(p) = self.panes.pane_mut(pid) {
                p.active = i;
            }
            self.panes.focused = pid;
            self.sync_active();
            self.focus_editor = true;
            ui.ctx().request_repaint();
        }
    }

    /// Closes a tab. Called only between frames' pane rendering (see `pending_close`).
    fn do_close(&mut self, t: Tab) {
        match t {
            Tab::Doc(id) => {
                if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                    self.request_close(i);
                }
            }
            Tab::Preview(_) => {
                self.panes.remove_tab(t);
                self.sync_active();
            }
            Tab::Media(id) => self.close_media(id),
            Tab::Panel(id) => self.close_panel(id),
        }
    }

    /// The editor area of the pane showing document `did`.
    fn pane_editor(&mut self, ui: &mut egui::Ui, did: u64, focused: bool) {
        let Some(idx) = self.docs.iter().position(|d| d.id == did) else { return };
        if focused {
            self.active = idx;
            let doc = &mut self.docs[idx];
            let (_, new_search) = self.find.refresh(&doc.text, doc.cursor_char);
            if new_search {
                if let Some((s, e)) = self.find.current_range() {
                    doc.jump = Some(Jump { start: s, end: e, select: false, focus: false });
                }
            }
            if self.find.open {
                self.find_bar(ui);
            }
        }
        let cmd = if focused { self.pending_cmd.take() } else { None };
        let focus = focused
            && std::mem::take(&mut self.focus_editor)
            && !(self.find.open && self.find.focus_query);
        let lang = if self.settings.syntax_highlighting { self.docs[idx].lang } else { crate::highlight::Lang::None };
        let paired = self.live_pair(did);
        let set_scroll = if paired {
            self.sync
                .get(&did)
                .and_then(|st| st.pending.filter(|(from_editor, _)| !from_editor).map(|(_, f)| f * st.e_max))
        } else {
            None
        };
        let marks = self.lsp_marks_for(idx);
        let path = self.docs[idx].path.clone();
        let no_breakpoints = Default::default();
        let breakpoints = path
            .as_deref()
            .map(|p| self.debugger.breakpoints_in(p).unwrap_or(&no_breakpoints));
        let lines_before = self.docs[idx].text.bytes().filter(|b| *b == b'\n').count() + 1;
        let params = editor::Params {
            font_size: self.settings.font_size,
            highlight: self.settings.syntax_highlighting,
            dark: self.settings.dark,
            word_wrap: self.settings.word_wrap,
            edit: editing::Cfg {
                tab_spaces: self.settings.tab_spaces,
                tab_width: self.settings.tab_width as usize,
                auto_indent: self.settings.auto_indent,
                auto_pair: self.settings.auto_pair,
                lang,
                html_auto_close: self.settings.html_auto_close,
                html_close_on_slash: self.settings.html_close_on_slash,
                html_self_close_void: self.settings.html_self_close_void,
                html_indent_between: self.settings.html_indent_between_tags,
                html_emmet: self.settings.html_emmet,
            },
            matches: if focused && self.find.open { &self.find.chars } else { &[] },
            current_match: if focused { self.find.current } else { None },
            set_scroll,
            show_line_numbers: self.settings.show_line_numbers,
            highlight_line: self.settings.highlight_current_line,
            indent_guides: self.settings.indent_guides,
            bracket_match: self.settings.bracket_match,
            show_markers: self.settings.show_change_markers,
            show_diagnostics: self.settings.show_diagnostics,
            lsp: if self.settings.show_diagnostics { &marks } else { &[] },
            breakpoints,
        };
        let doc = &mut self.docs[idx];
        let out = editor::show(ui, doc, &params, cmd, focus);
        if out.changed {
            doc.touch();
        }
        if let Some(path) = path.as_deref() {
            if out.lines != lines_before {
                let delta = out.lines as isize - lines_before as isize;
                self.debugger.shift_breakpoints(path, out.line, delta);
            }
            if let Some(line) = out.gutter_clicked {
                if let Err(e) = self.debugger.action(debugger::Action::ToggleBreakpoint(path.to_path_buf(), line)) {
                    self.say(e);
                }
            }
        }
        let doc = &mut self.docs[idx];
        if self.settings.lsp_enabled {
            if let (Some(path), Some(root)) = (
                doc.path.as_deref(),
                self.explorer.root.as_deref().or_else(|| doc.path.as_deref().and_then(Path::parent)),
            ) {
                self.lsp.sync_document(
                    root,
                    path,
                    doc.lang,
                    &doc.text,
                    doc.rev,
                    &self.settings.lsp_server_command,
                );
            }
        }
        let notice = doc.notice.take();
        if let Some(n) = notice {
            self.say(n);
        }
        if paired {
            let pane_hot = focused || ui.rect_contains_pointer(ui.min_rect());
            let st = self.sync.entry(did).or_default();
            let (off, max) = out.scroll;
            st.e_max = max;
            let frac = if max > 1.0 { (off / max).clamp(0.0, 1.0) } else { 0.0 };
            if set_scroll.is_some() {
                st.pending = None;
                st.e_frac = frac;
            } else if (frac - st.e_frac).abs() > 0.004 {
                st.e_frac = frac;
                if pane_hot {
                    st.pending = Some((true, frac));
                    ui.ctx().request_repaint();
                }
            }
        }
        self.problem = if focused { out.problem.clone() } else { self.problem.take() };
        if focused {
            self.cursor_info = (out.line, out.col, out.selected, out.lines);
            self.cursor_count = out.cursors;
        }
    }

    fn pane_panel(&mut self, ui: &mut egui::Ui, id: u64) {
        let ctx = ui.ctx().clone();
        let Some(i) = self.panels.iter().position(|p| p.id() == id) else { return };
        if let Panel::Term(t) = &mut self.panels[i] {
            if let Some(TermAct::Close) = t.show(ui) {
                self.pending_close.push(Tab::Panel(id));
            }
            return;
        }
        let merge_action = match &mut self.panels[i] {
            Panel::Merge(m) => Some(m.ui(ui)),
            _ => None,
        };
        if let Some(action) = merge_action {
            match action {
                Some(merge::Action::Apply(text)) => self.apply_merge(id, text),
                Some(merge::Action::Close) => self.pending_close.push(Tab::Panel(id)),
                None => {}
            }
            return;
        }
        let act = match &mut self.panels[i] {
            Panel::Diff(d) => d.ui(ui),
            Panel::Merge(_) | Panel::Term(_) => None,
        };
        match act {
            Some(DiffAct::Reload) => self.reload_diff(id),
            Some(DiffAct::OpenFile(rel)) => {
                if let Some(root) = self.git.root() {
                    self.pending_open.push(root.join(rel));
                }
            }
            Some(DiffAct::RevertHunk(patch)) => {
                let Some(root) = self.git.root().map(Path::to_path_buf) else { return };
                self.release_holds();
                self.git.start_op(&ctx, "Reverting…", move || OpDone {
                    result: git::revert_hunk(&root, &patch),
                    touched: Touched::External,
                    clear_message: false,
                });
            }
            None => {}
        }
    }

    fn terminal_ids(&self) -> Vec<u64> {
        self.panels.iter().filter(|p| matches!(p, Panel::Term(_))).map(|p| p.id()).collect()
    }

    fn terminal_cwd(&self) -> PathBuf {
        self.git_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."))
    }

    /// A new terminal tab in the focused pane.
    fn new_terminal(&mut self, ctx: &egui::Context) {
        let id = self.alloc_id();
        let n = self.terminal_ids().len() + 1;
        match Terminal::spawn(id, format!("Terminal {n}"), &self.terminal_cwd(), ctx) {
            Ok(t) => {
                self.panels.push(Panel::Term(t));
                self.show_panel(id);
            }
            Err(e) => self.say(e),
        }
    }

    /// F5: run the current file or project in the "Run" terminal.
    fn run_project(&mut self, ctx: &egui::Context) {
        // Run what is on screen, not what was last saved.
        if let Some(i) = self.docs.iter().position(|d| Some(d.id) == self.panes.active_tab().map(|t| t.doc_id())) {
            if let (true, Some(p)) = (self.docs[i].dirty, self.docs[i].path.clone()) {
                if let Err(e) = self.docs[i].save_to(&p) {
                    self.docs[i].conflict_prompted = false;
                    self.say(format!("Not run, could not save: {e}"));
                    return;
                }
            }
        }
        let file = match self.panes.active_tab() {
            Some(Tab::Doc(id) | Tab::Preview(id)) => self.docs.iter().find(|d| d.id == id).and_then(|d| d.path.clone()),
            _ => None,
        };
        let shell = run::Shell::from_program(&crate::terminal::default_shell().0);
        match run::detect(self.explorer.root.as_deref(), file.as_deref(), shell) {
            None => self.say("Nothing to run here. Open a runnable file or a project folder."),
            Some(Plan::Browser(p)) => match run::open_in_browser(&p) {
                Ok(()) => self.say(format!("Opened {} in your browser", display_name(&p))),
                Err(e) => self.say(e),
            },
            Some(Plan::Refused(why)) => self.say(why),
            Some(Plan::Shell { command, cwd, label }) => {
                let editor_pane = self.panes.focused;
                let existing = self.run_terminal.filter(|id| self.panels.iter().any(|p| p.id() == *id));
                let id = existing.unwrap_or_else(|| self.alloc_id());
                // A fresh shell each time: right folder, no half-finished command underneath.
                match Terminal::spawn(id, format!("Run: {label}"), &cwd, ctx) {
                    Ok(mut t) => {
                        t.no_autofocus();
                        t.send(&format!("{command}\r"));
                        match self.panels.iter().position(|p| p.id() == id) {
                            Some(i) => self.panels[i] = Panel::Term(t),
                            None => {
                                self.panels.push(Panel::Term(t));
                                self.panes.drop_tab(editor_pane, layout::Zone::Bottom, Tab::Panel(id));
                                self.panes.focused = editor_pane;
                                self.sync_active();
                            }
                        }
                        self.run_terminal = Some(id);
                        self.say(format!("Running: {command}"));
                    }
                    Err(e) => self.say(e),
                }
            }
        }
    }

    fn fill_diff(&self, d: &mut DiffView) {
        let Some(root) = self.git.root() else {
            d.set_text(Err("This folder is not a Git repository".into()));
            return;
        };
        let r = match &d.source {
            diffview::Source::File(c) => git::diff_file(root, c, self.git.snap.has_commits),
            diffview::Source::Commit { hash, .. } => git::show_commit(root, hash),
        };
        d.set_text(r);
    }

    fn reload_diff(&mut self, id: u64) {
        if let Some(i) = self.panels.iter().position(|p| p.id() == id) {
            if !matches!(self.panels[i], Panel::Diff(_)) {
                return;
            }
            let Panel::Diff(mut d) = self.panels.remove(i) else { return };
            self.fill_diff(&mut d);
            self.panels.insert(i, Panel::Diff(d));
        }
    }

    fn reload_all_diffs(&mut self) {
        let ids: Vec<u64> = self.panels.iter().map(|p| p.id()).collect();
        for id in ids {
            self.reload_diff(id);
        }
    }

    fn open_diff(&mut self, source: diffview::Source) {
        let same = |a: &diffview::Source, b: &diffview::Source| match (a, b) {
            (diffview::Source::File(x), diffview::Source::File(y)) => x.path == y.path,
            (diffview::Source::Commit { hash: x, .. }, diffview::Source::Commit { hash: y, .. }) => x == y,
            _ => false,
        };
        let existing = self.panels.iter().find_map(|p| match p {
            Panel::Diff(d) if same(&d.source, &source) => Some(d.id),
            _ => None,
        });
        if let Some(id) = existing {
            self.reload_diff(id);
            self.show_panel(id);
            return;
        }
        let id = self.alloc_id();
        let mut d = DiffView::new(id, source);
        self.fill_diff(&mut d);
        self.panels.push(Panel::Diff(d));
        self.show_panel(id);
    }

    fn pane_preview(&mut self, ui: &mut egui::Ui, did: u64) {
        let Some(doc) = self.docs.iter().find(|d| d.id == did) else { return };
        let bg = theme::color(ui.ctx(), ColorRole::SurfaceContainerLowest);
        ui.painter().rect_filled(ui.available_rect_before_wrap(), 0.0, bg);
        let base = doc.path.as_deref().and_then(Path::parent);
        let paired = self.live_pair(did);
        let set = if paired {
            self.sync
                .get(&did)
                .and_then(|st| st.pending.filter(|(from_editor, _)| *from_editor).map(|(_, f)| f * st.p_max))
        } else {
            None
        };
        let mut area = egui::ScrollArea::vertical().id_salt(("kiria_md_preview", did)).auto_shrink([false, false]);
        if let Some(y) = set {
            area = area.vertical_scroll_offset(y.max(0.0));
        }
        let (dark, width) = (self.settings.dark, self.settings.md_preview_width);
        let out = area.show(ui, |ui| {
            egui::Frame::new().inner_margin(Margin::symmetric(28, 20)).show(ui, |ui| {
                md::show(ui, &doc.text, base, dark, width);
            });
        });
        if paired {
            let hot = ui.rect_contains_pointer(ui.min_rect());
            let st = self.sync.entry(did).or_default();
            let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
            st.p_max = max;
            let frac = if max > 1.0 { (out.state.clamped_offset().y / max).clamp(0.0, 1.0) } else { 0.0 };
            if set.is_some() {
                st.pending = None;
                st.p_frac = frac;
            } else if (frac - st.p_frac).abs() > 0.004 {
                st.p_frac = frac;
                if hot {
                    st.pending = Some((false, frac));
                    ui.ctx().request_repaint();
                }
            }
        }
    }

    fn render_pane(&mut self, ui: &mut egui::Ui, rect: Rect, pid: PaneId) {
        self.pane_rects.insert(pid, rect);
        // Clicking anywhere in a pane focuses it.
        if self.dialog.is_none() && self.palette.is_none() {
            let pressed = ui.input(|i| i.pointer.primary_pressed());
            if pressed {
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                    if rect.contains(p) && self.panes.focused != pid {
                        self.panes.focused = pid;
                        self.sync_active();
                        ui.ctx().request_repaint();
                    }
                }
            }
        }
        let focused = self.panes.focused == pid;
        let tab = self
            .panes
            .pane(pid)
            .and_then(|p| p.tabs.get(p.active).copied());
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            ui.set_clip_rect(rect.intersect(ui.clip_rect()));
            self.tab_strip(ui, pid, focused);
            match tab {
                Some(Tab::Doc(id)) => self.pane_editor(ui, id, focused),
                Some(Tab::Preview(id)) => self.pane_preview(ui, id),
                Some(Tab::Panel(id)) => self.pane_panel(ui, id),
                Some(Tab::Media(id)) => {
                    let mut vol = self.settings.media_volume;
                    if let Some(m) = self.media.iter_mut().find(|m| m.id == id) {
                        media::show(ui, m, &mut vol);
                    }
                    if (vol - self.settings.media_volume).abs() > f32::EPSILON {
                        self.settings.media_volume = vol;
                    }
                }
                None => {}
            }
        });
    }

    fn render_node(&mut self, ui: &mut egui::Ui, rect: Rect, node: &mut Node) {
        match node {
            Node::Leaf(id) => self.render_pane(ui, rect, *id),
            Node::Split { dir, frac, a, b } => {
                let sep = 6.0;
                let row = *dir == layout::Dir::Row;
                let total = if row { rect.width() } else { rect.height() } - sep;
                let first = (total * *frac).round();
                let (ra, rs, rb) = if row {
                    (
                        Rect::from_min_size(rect.min, vec2(first, rect.height())),
                        Rect::from_min_size(egui::pos2(rect.left() + first, rect.top()), vec2(sep, rect.height())),
                        Rect::from_min_max(egui::pos2(rect.left() + first + sep, rect.top()), rect.max),
                    )
                } else {
                    (
                        Rect::from_min_size(rect.min, vec2(rect.width(), first)),
                        Rect::from_min_size(egui::pos2(rect.left(), rect.top() + first), vec2(rect.width(), sep)),
                        Rect::from_min_max(egui::pos2(rect.left(), rect.top() + first + sep), rect.max),
                    )
                };
                let sid = Id::unique(("kiria_split", first_leaf(a), first_leaf(b)));
                let resp = ui.interact(rs, sid, Sense::drag());
                if resp.dragged() {
                    let d = resp.drag_delta();
                    *frac = (*frac + if row { d.x } else { d.y } / total.max(1.0)).clamp(0.12, 0.88);
                }
                if resp.hovered() || resp.dragged() {
                    ui.ctx().set_cursor_icon(if row {
                        egui::CursorIcon::ResizeHorizontal
                    } else {
                        egui::CursorIcon::ResizeVertical
                    });
                }
                let col = if resp.hovered() || resp.dragged() {
                    theme::color(ui.ctx(), ColorRole::Primary)
                } else {
                    theme::color(ui.ctx(), ColorRole::OutlineVariant)
                };
                let line = if row {
                    Rect::from_center_size(rs.center(), vec2(2.0, rs.height()))
                } else {
                    Rect::from_center_size(rs.center(), vec2(rs.width(), 2.0))
                };
                ui.painter().rect_filled(line, 0.0, col);
                self.render_node(ui, ra, a);
                self.render_node(ui, rb, b);
            }
        }
    }

    /// Shows the drop target while a tab is dragged, and performs the drop.
    fn drag_overlay(&mut self, ui: &mut egui::Ui) {
        let Some(d) = &self.drag else { return };
        let (tab, _from) = (d.tab, d.from);
        let ctx = ui.ctx().clone();
        let (pos, released) = ctx.input(|i| {
            (
                i.pointer.interact_pos().or(i.pointer.hover_pos()),
                i.pointer.any_released(),
            )
        });
        let Some(pos) = pos else {
            if released {
                self.drag = None;
            }
            return;
        };
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);

        let (name, _) = self.tab_title(tab);
        egui::Area::new(Id::unique("kiria_drag_ghost"))
            .order(Order::Tooltip)
            .fixed_pos(pos + vec2(14.0, 10.0))
            .interactable(false)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::color(&ctx, ColorRole::SurfaceContainerHighest))
                    .stroke(egui::Stroke::new(1.0, theme::color(&ctx, ColorRole::Primary)))
                    .corner_radius(8)
                    .inner_margin(Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.label(RichText::new(name).size(13.0));
                    });
            });

        let target = self
            .pane_rects
            .iter()
            .find(|(_, r)| r.contains(pos))
            .map(|(id, r)| (*id, *r));
        if let Some((pid, r)) = target {
            let strip_h = 36.0;
            let body = Rect::from_min_max(egui::pos2(r.left(), r.top() + strip_h), r.max);
            let zone = if pos.y < r.top() + strip_h {
                Zone::Center
            } else {
                let fx = (pos.x - body.left()) / body.width().max(1.0);
                let fy = (pos.y - body.top()) / body.height().max(1.0);
                if fx < 0.25 {
                    Zone::Left
                } else if fx > 0.75 {
                    Zone::Right
                } else if fy < 0.25 {
                    Zone::Top
                } else if fy > 0.75 {
                    Zone::Bottom
                } else {
                    Zone::Center
                }
            };
            let hl = match zone {
                Zone::Left => Rect::from_min_max(body.min, egui::pos2(body.center().x, body.bottom())),
                Zone::Right => Rect::from_min_max(egui::pos2(body.center().x, body.top()), body.max),
                Zone::Top => Rect::from_min_max(body.min, egui::pos2(body.right(), body.center().y)),
                Zone::Bottom => Rect::from_min_max(egui::pos2(body.left(), body.center().y), body.max),
                Zone::Center => body,
            };
            let primary = theme::color(&ctx, ColorRole::Primary);
            let painter = ctx.layer_painter(egui::LayerId::new(Order::Foreground, Id::unique("kiria_drop_zone")));
            painter.rect_filled(hl.shrink(3.0), 8.0, primary.gamma_multiply(0.25));
            painter.rect_stroke(hl.shrink(3.0), 8.0, egui::Stroke::new(2.0, primary), egui::StrokeKind::Inside);
            if released {
                self.panes.drop_tab(pid, zone, tab);
                self.sync_active();
                self.focus_editor = true;
            }
        }
        if released {
            self.drag = None;
        }
    }

    fn central(&mut self, ui: &mut egui::Ui) -> Vec<Action> {
        if self.docs.is_empty() && self.media.is_empty() && self.panels.is_empty() {
            return self.welcome(ui);
        }
        self.pane_rects.clear();
        let rect = ui.available_rect_before_wrap();
        let mut root = std::mem::replace(&mut self.panes.root, Node::Leaf(0));
        self.render_node(ui, rect, &mut root);
        self.panes.root = root;
        self.drag_overlay(ui);
        // Now that the tree is back in place it is safe to change it.
        for t in std::mem::take(&mut self.pending_close) {
            self.do_close(t);
        }
        for p in std::mem::take(&mut self.pending_open) {
            self.open_path(&p);
        }
        Vec::new()
    }

    // ------------------------------------------------------- find & replace

    fn close_find(&mut self) {
        self.find.open = false;
        self.focus_editor = true;
        if let (Some((s, e)), Some(doc)) = (self.find.current_range(), self.docs.get_mut(self.active)) {
            doc.jump = Some(Jump {
                start: s,
                end: e,
                select: true,
                focus: true,
            });
        }
    }

    fn do_replace(&mut self) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        let Some(cur) = self.find.current else { return };
        let Some(&(start, _)) = self.find.chars.get(cur) else { return };
        let Some(new_text) = self.find.replace_current(&doc.text) else { return };
        doc.text = new_text;
        doc.touch();
        let caret = doc.cursor_char;
        self.find.refresh(&doc.text, caret);
        // Continue after the text we just inserted.
        let after = start + self.find.replacement.chars().count();
        self.find.current = if self.find.chars.is_empty() {
            None
        } else {
            Some(self.find.chars.iter().position(|(s, _)| *s >= after).unwrap_or(0))
        };
        if let Some((s, e)) = self.find.current_range() {
            doc.jump = Some(Jump {
                start: s,
                end: e,
                select: false,
                focus: false,
            });
        }
    }

    fn do_replace_all(&mut self) {
        let Some(doc) = self.docs.get_mut(self.active) else { return };
        if self.find.bytes.is_empty() {
            return;
        }
        let (text, n) = self.find.replace_all(&doc.text);
        doc.text = text;
        doc.touch();
        self.say(format!("Replaced {n} occurrence{}", if n == 1 { "" } else { "s" }));
    }

    fn find_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let c = |role| theme::color(&ctx, role);
        let (mut next, mut prev, mut close, mut replace, mut replace_all) =
            (false, false, false, false, false);
        let find_id = Id::unique("kiria_find_query");
        let repl_id = Id::unique("kiria_find_replace");

        egui::Frame::new()
            .fill(c(ColorRole::SurfaceContainerLow))
            .stroke(egui::Stroke::new(1.0, c(ColorRole::OutlineVariant)))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let input_count = if self.find.show_replace { 2.0 } else { 1.0 };
                    let reserved = if self.find.show_replace { 390.0 } else { 300.0 };
                    let input_width =
                        ((ui.available_width() - reserved) / input_count).max(80.0);
                    let icon = if self.find.show_replace { "expand_more" } else { "chevron_right" };
                    if ui
                        .add(icon_button_standard(icon).size(egui_material3::IconButtonSize::ExtraSmall))
                        .on_hover_text("Toggle replace")
                        .clicked()
                    {
                        self.find.show_replace = !self.find.show_replace;
                    }

                    let q = ui.add_sized(
                        [input_width, 26.0],
                        egui::TextEdit::singleline(&mut self.find.query)
                            .id(find_id)
                            .hint_text("Find")
                            .margin(Margin::symmetric(8, 5)),
                    );
                    if self.find.focus_query {
                        q.request_focus();
                        self.find.focus_query = false;
                    }
                    if q.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        if ui.input(|i| i.modifiers.shift) {
                            prev = true;
                        } else {
                            next = true;
                        }
                        q.request_focus();
                    }
                    if q.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                        close = true;
                    }

                    let count = if self.find.query.is_empty() {
                        String::new()
                    } else if self.find.chars.is_empty() {
                        "No results".to_owned()
                    } else {
                        format!("{} of {}", self.find.current.map_or(0, |c| c + 1), self.find.chars.len())
                    };
                    ui.add_sized(
                        [58.0, 24.0],
                        egui::Label::new(RichText::new(count).size(12.5).color(
                            if self.find.chars.is_empty() && !self.find.query.is_empty() {
                                c(ColorRole::Error)
                            } else {
                                c(ColorRole::OnSurfaceVariant)
                            },
                        )),
                    );

                    let toggle = |ui: &mut egui::Ui, on: &mut bool, label: &str, tip: &str| {
                        let b = egui::Button::new(RichText::new(label).strong().size(13.0))
                            .selected(*on)
                            .min_size(vec2(30.0, 26.0));
                        if ui.add(b).on_hover_text(tip).clicked() {
                            *on = !*on;
                        }
                    };
                    toggle(ui, &mut self.find.case_sensitive, "Aa", "Match case");
                    toggle(ui, &mut self.find.whole_word, "W", "Whole word");

                    let small = egui_material3::IconButtonSize::ExtraSmall;
                    if ui
                        .add(icon_button_standard("keyboard_arrow_up").size(small))
                        .on_hover_text("Previous match (Shift+Enter)")
                        .clicked()
                    {
                        prev = true;
                    }
                    if ui
                        .add(icon_button_standard("keyboard_arrow_down").size(small))
                        .on_hover_text("Next match (Enter)")
                        .clicked()
                    {
                        next = true;
                    }
                    if self.find.show_replace {
                        let r = ui.add_sized(
                            [input_width, 26.0],
                            egui::TextEdit::singleline(&mut self.find.replacement)
                                .id(repl_id)
                                .hint_text("Replace with")
                                .margin(Margin::symmetric(8, 5)),
                        );
                        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            replace = true;
                            r.request_focus();
                        }
                        if r.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                            close = true;
                        }
                        if ui
                            .add(icon_button_standard("done").size(small))
                            .on_hover_text("Replace current match")
                            .clicked()
                        {
                            replace = true;
                        }
                        if ui
                            .add(icon_button_standard("done_all").size(small))
                            .on_hover_text("Replace all matches")
                            .clicked()
                        {
                            replace_all = true;
                        }
                    }
                    if ui
                        .add(icon_button_standard("close").size(small))
                        .on_hover_text("Close (Esc)")
                        .clicked()
                    {
                        close = true;
                    }
                });
            });

        if next {
            self.find_step(true, false);
        }
        if prev {
            self.find_step(false, false);
        }
        if replace {
            self.do_replace();
        }
        if replace_all {
            self.do_replace_all();
        }
        if close {
            self.close_find();
        }
    }

    // ------------------------------------------------------------ status bar

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let muted = theme::color(&ctx, ColorRole::OnSurfaceVariant);
        let strong = theme::color(&ctx, ColorRole::OnSurface);
        let txt = |s: String, col: Color32| RichText::new(s).size(12.5).color(col);
        let mut problem_jump = None;

        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            ui.add_space(8.0);
            // Terminal and Run buttons.
            for (icon, tip, act) in [
                ("terminal", "Terminal (Ctrl+`)", Action::ToggleTerminal),
                ("play_arrow", "Run (F5)", Action::Run),
            ] {
                let b = ui
                    .add(egui::Label::new(RichText::new(material_symbol_text(icon)).size(17.0).color(strong)).sense(Sense::click()))
                    .on_hover_text(tip)
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if b.clicked() {
                    self.queued.push(act);
                }
            }
            if let Some(Tab::Panel(id)) = self.panes.active_tab() {
                if let Some(p) = self.panels.iter().find(|p| p.id() == id) {
                    let kind = match p {
                        Panel::Term(_) => "Terminal",
                        Panel::Merge(_) => "Merge",
                        Panel::Diff(_) => "Diff",
                    };
                    ui.label(txt(p.title(), strong));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(6.0);
                        ui.label(txt(kind.into(), strong));
                    });
                    return;
                }
            }
            if let Some(Tab::Media(id)) = self.panes.active_tab() {
                if let Some(m) = self.media.iter().find(|m| m.id == id) {
                    let kind = if m.kind == media::MediaKind::Audio { "Audio" } else { "Image" };
                    ui.label(txt(m.name(), strong));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(6.0);
                        ui.label(txt(kind.into(), strong));
                        if self.git.root().is_some() {
                            let chip = ui
                                .add(egui::Label::new(txt(format!("{} {}", material_symbol_text("fork_right"), self.git.snap.branch), muted)).sense(Sense::click()))
                                .on_hover_text("Switch branch")
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if chip.clicked() {
                                self.branch_menu = Some(chip.rect);
                            }
                        }
                    });
                    return;
                }
            }
            // Read the focused pane's tab directly: `self.active` is only refreshed
            // while the panes draw, which happens after this bar in the same frame.
            let shown = match self.panes.active_tab() {
                Some(t @ (Tab::Doc(_) | Tab::Preview(_))) => self.docs.iter().find(|d| d.id == t.doc_id()),
                _ => self.docs.get(self.active),
            };
            let Some(doc) = shown else {
                ui.label(txt("Ready".into(), muted));
                return;
            };
            let (line, col, sel, lines) = self.cursor_info;
            let mut pos = format!("Ln {line}, Col {col}");
            if sel > 0 {
                pos.push_str(&format!("  ({sel} selected)"));
            }
            ui.label(txt(pos, strong));
            ui.label(txt(format!("{lines} lines"), muted));
            if self.cursor_count > 1 {
                ui.label(txt(format!("{} cursors", self.cursor_count), theme::color(&ctx, ColorRole::Primary)));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(6.0);
                if let Some((_, _, marks)) = self.lsp_marks.get(&doc.id).filter(|m| !m.2.is_empty()) {
                    let errors = marks.iter().filter(|m| m.severity == 1).count();
                    let warnings = marks.iter().filter(|m| m.severity == 2).count();
                    let color = if errors > 0 {
                        Color32::from_rgb(0xE5, 0x39, 0x35)
                    } else {
                        Color32::from_rgb(0xF0, 0xA0, 0x30)
                    };
                    let list: Vec<String> =
                        marks.iter().take(20).map(|m| format!("Line {}: {}", m.line + 1, m.message)).collect();
                    let label = format!("{errors} errors, {warnings} warnings");
                    let chip = ui
                        .add(egui::Label::new(txt(label, color)).sense(Sense::click()))
                        .on_hover_text(list.join("\n"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if chip.clicked() {
                        // The next one after the caret, wrapping around.
                        let next = marks.iter().find(|m| m.start > doc.cursor_char).or(marks.first());
                        problem_jump = next.map(|m| (doc.id, m.start));
                    }
                }
                if let Some(info) = &self.lsp_info {
                    ui.label(txt("LSP hover".into(), theme::color(&ctx, ColorRole::Primary)))
                        .on_hover_text(info);
                }
                if let Some(status) = &self.lsp.status {
                    ui.label(txt(status.clone(), muted));
                }
                if doc.dirty {
                    ui.label(txt("● Unsaved".into(), theme::color(&ctx, ColorRole::Primary)));
                } else if doc.path.is_some() {
                    ui.label(txt(format!("{} Saved", material_symbol_text("check")), muted));
                }
                ui.label(txt("UTF-8".into(), muted));
                ui.label(txt(if doc.crlf { "CRLF" } else { "LF" }.into(), muted));
                let lang = if self.settings.syntax_highlighting { doc.lang } else { crate::highlight::Lang::None };
                ui.label(txt(lang.name().into(), strong));
                ui.label(txt(
                    format!("Autosave {}", if self.settings.autosave { "on" } else { "off" }),
                    muted,
                ));
                if let Some(msg) = &self.problem {
                    ui.label(txt(format!("{} {}", material_symbol_text("error"), msg), Color32::from_rgb(0xE5, 0x39, 0x35)));
                }
                if self.git.root().is_some() {
                    let chip = ui
                        .add(egui::Label::new(txt(format!("{} {}", material_symbol_text("fork_right"), self.git.snap.branch), muted)).sense(Sense::click()))
                        .on_hover_text("Switch branch")
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if chip.clicked() {
                        self.branch_menu = Some(chip.rect);
                    }
                }
                ui.label(txt(
                    format!("Wrap {}", if self.settings.word_wrap { "on" } else { "off" }),
                    muted,
                ));
            });
        });
        if let Some((id, at)) = problem_jump {
            if let Some(d) = self.docs.iter_mut().find(|d| d.id == id) {
                d.jump = Some(Jump { start: at, end: at, select: true, focus: true });
            }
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
        draw_petals(ui, rect, self.started.elapsed().as_secs_f32());
        ctx.request_repaint();
        ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((rect.height() * 0.24).max(20.0));
                ui.add(
                    egui::Image::new(egui::include_image!("../assets/logo.svg"))
                        .fit_to_exact_size(vec2(96.0, 96.0)),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Kiria")
                        .size(32.0)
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
                ui.add_space(14.0);
                ui.label(
                    RichText::new("Press Ctrl+Shift+P for the command palette")
                        .color(theme::color(&ctx, ColorRole::OnSurfaceVariant)),
                );
            });
        });
        actions
    }

    fn toast_ui(&mut self, ctx: &egui::Context) {
        let Some((msg, since)) = &self.toast else { return };
        let age = since.elapsed();
        if age > Duration::from_millis(3200) {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        egui::Area::new(Id::unique("kiria_toast"))
            .order(Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -44.0))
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

// ------------------------------------------------------------------- dialogs

const PRESETS: &[(&str, [u8; 3])] = &[
    ("Kiria red", storage::DEFAULT_SEED),
    ("Sakura", [0xE9, 0x6A, 0x9B]),
    ("Orange", [0xF5, 0x7C, 0x00]),
    ("Gold", [0xF9, 0xA8, 0x25]),
    ("Green", [0x43, 0xA0, 0x47]),
    ("Teal", [0x00, 0x89, 0x7B]),
    ("Blue", [0x1E, 0x88, 0xE5]),
    ("Indigo", [0x5C, 0x6B, 0xC0]),
    ("Purple", [0x8E, 0x24, 0xAA]),
];

fn settings_ui(ui: &mut egui::Ui, s: &mut Settings, tab: &mut SettingsTab) {
    let ctx = ui.ctx().clone();
    let c = |role| theme::color(&ctx, role);
    let height = 430.0;
    ui.set_min_size(vec2(780.0, height));
    // The dialog surface and the default slider track share a colour.
    {
        let v = ui.visuals_mut();
        v.widgets.inactive.bg_fill = c(ColorRole::SurfaceContainerHighest);
        v.widgets.inactive.weak_bg_fill = c(ColorRole::SurfaceContainerHighest);
        v.widgets.hovered.bg_fill = c(ColorRole::OutlineVariant);
        v.selection.bg_fill = c(ColorRole::Primary);
        v.selection.stroke.color = c(ColorRole::OnPrimary);
        ui.spacing_mut().slider_width = 240.0;
    }

    ui.horizontal_top(|ui| {
        // Side tabs.
        ui.vertical(|ui| {
            ui.set_width(170.0);
            for (t, icon, label) in [
                (SettingsTab::Appearance, "palette", "Appearance"),
                (SettingsTab::Editor, "code", "Editor"),
                (SettingsTab::Languages, "html", "Languages"),
                (SettingsTab::SourceControl, "fork_right", "Source Control"),
                (SettingsTab::Media, "audio_file", "Media"),
                (SettingsTab::Files, "save", "Files & Recovery"),
                (SettingsTab::About, "info", "About"),
            ] {
                let (rect, resp) = ui.allocate_exact_size(vec2(170.0, 42.0), Sense::click());
                if *tab == t {
                    ui.painter()
                        .rect_filled(rect, 21.0, c(ColorRole::PrimaryContainer).gamma_multiply(0.6));
                } else if resp.hovered() {
                    ui.painter()
                        .rect_filled(rect, 21.0, c(ColorRole::SurfaceContainerHighest));
                }
                ui.painter().text(
                    rect.left_center() + vec2(16.0, 0.0),
                    Align2::LEFT_CENTER,
                    material_symbol_text(icon),
                    FontId::proportional(20.0),
                    c(ColorRole::OnSurface),
                );
                ui.painter().text(
                    rect.left_center() + vec2(48.0, 0.0),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(14.5),
                    c(ColorRole::OnSurface),
                );
                if resp.clicked() {
                    *tab = t;
                }
            }
        });

        // Divider.
        let (div, _) = ui.allocate_exact_size(vec2(1.0, height), Sense::hover());
        ui.painter().rect_filled(div, 0.0, c(ColorRole::OutlineVariant));
        ui.add_space(14.0);

        // Page.
        ui.vertical(|ui| {
            ui.set_min_width(540.0);
            egui::ScrollArea::vertical()
                .id_salt("settings_page")
                .max_height(height)
                .auto_shrink([false, false])
                .show(ui, |ui| match *tab {
                    SettingsTab::Appearance => appearance_page(ui, s),
                    SettingsTab::Editor => {
                        section(ui, "Font size");
                        ui.add(
                            egui::Slider::new(&mut s.font_size, 10.0..=28.0)
                                .step_by(0.5)
                                .trailing_fill(true)
                                .suffix(" px"),
                        );
                        ui.add_space(18.0);
                        section(ui, "Typing");
                        ui.add(egui_material3::switch(&mut s.tab_spaces).text("Tab key inserts spaces"));
                        ui.add_enabled_ui(s.tab_spaces, |ui| {
                            let mut w = s.tab_width as f32;
                            ui.add(
                                egui::Slider::new(&mut w, 1.0..=8.0)
                                    .step_by(1.0)
                                    .trailing_fill(true)
                                    .suffix(" spaces per tab"),
                            );
                            s.tab_width = w as u8;
                        });
                        ui.add_space(6.0);
                        ui.add(egui_material3::switch(&mut s.auto_indent).text("Auto-indent on Enter"));
                        ui.add(egui_material3::switch(&mut s.auto_pair).text("Pair brackets and quotes"));
                        ui.add(egui_material3::switch(&mut s.word_wrap).text("Word wrap"));
                        ui.add_space(18.0);
                        section(ui, "Code");
                        ui.add(
                            egui_material3::switch(&mut s.syntax_highlighting)
                                .text("Syntax highlighting"),
                        );
                        hint(ui, "HTML, Python, CSS, JavaScript, JSON and Markdown. Colours follow your accent colour.");
                        ui.add_space(14.0);
                        section(ui, "Display");
                        ui.add(egui_material3::switch(&mut s.show_line_numbers).text("Line numbers"));
                        ui.add(egui_material3::switch(&mut s.highlight_current_line).text("Highlight the current line"));
                        ui.add(egui_material3::switch(&mut s.indent_guides).text("Indent guides"));
                        ui.add(egui_material3::switch(&mut s.bracket_match).text("Highlight the matching bracket"));
                        ui.add(egui_material3::switch(&mut s.show_change_markers).text("Change markers in the gutter"));
                        hint(ui, "Green, orange and red bars next to added, changed and removed lines (compared with Git's last commit).");
                        ui.add_space(14.0);
                        section(ui, "On save");
                        ui.add(egui_material3::switch(&mut s.trim_trailing_whitespace).text("Trim trailing whitespace"));
                        ui.add(egui_material3::switch(&mut s.ensure_final_newline).text("Ensure the file ends with a newline"));
                        hint(ui, "Applied when you save with Ctrl+S, not by autosave (so text never jumps while you type).");
                        ui.add_space(14.0);
                        section(ui, "Startup");
                        ui.add(
                            egui_material3::switch(&mut s.restore_session)
                                .text("Restore folder, open files and window"),
                        );
                    }
                    SettingsTab::Languages => {
                        section(ui, "Language server protocol");
                        ui.add(egui_material3::switch(&mut s.lsp_enabled).text("Enable LSP features"));
                        hint(ui, "Completion, hover, navigation, references, formatting and live diagnostics. Kiria detects common servers such as rust-analyzer and typescript-language-server when installed.");
                        ui.label("Optional custom server command (arguments separated by spaces)");
                        ui.add(
                            egui::TextEdit::singleline(&mut s.lsp_server_command)
                                .hint_text("Leave blank to auto-detect by language")
                                .desired_width(f32::INFINITY),
                        );
                        ui.add_space(18.0);
                        section(ui, "Debug adapter protocol");
                        ui.label("Adapter command (blank uses lldb-dap for Rust or debugpy for Python)");
                        ui.add(
                            egui::TextEdit::singleline(&mut s.debug_adapter_command)
                                .hint_text("e.g. lldb-dap or python3 -m debugpy.adapter")
                                .desired_width(f32::INFINITY),
                        );
                        ui.label("Optional launch arguments as JSON");
                        ui.add(
                            egui::TextEdit::multiline(&mut s.debug_launch_config)
                                .hint_text(r#"{"args": [], "stopOnEntry": true}"#)
                                .desired_rows(3)
                                .desired_width(f32::INFINITY),
                        );
                        hint(ui, "The default launch config supplies the active file and workspace folder. Use ${file} and ${workspaceFolder} in custom values.");
                        ui.add_space(18.0);
                        section(ui, "Syntax errors");
                        ui.add(egui_material3::switch(&mut s.show_diagnostics).text("Wavy red lines under invalid syntax"));
                        hint(ui, "HTML, CSS, JavaScript, Python and JSON. Hover a line to read the problem; the caret's problem also shows in the status bar.");
                        ui.add_space(18.0);
                        section(ui, "HTML tags");
                        ui.add(egui_material3::switch(&mut s.html_auto_close).text("Auto-close tags when you type >"));
                        ui.add_enabled_ui(s.html_auto_close, |ui| {
                            ui.add(egui_material3::switch(&mut s.html_self_close_void).text("Write void elements as <br />"));
                        });
                        ui.add(egui_material3::switch(&mut s.html_close_on_slash).text("Complete the closing tag after typing </"));
                        ui.add(egui_material3::switch(&mut s.html_emmet).text("Emmet: Tab expands ul>li*3, div.card, !"));
                        ui.add(egui_material3::switch(&mut s.html_indent_between_tags).text("Enter between <div></div> opens an indented block"));
                        ui.add_space(18.0);
                        section(ui, "Markdown");
                        ui.add(egui_material3::switch(&mut s.md_sync_scroll).text("Scroll the editor and live preview together"));
                        ui.add_space(6.0);
                        ui.add(
                            egui::Slider::new(&mut s.md_preview_width, 480.0..=1600.0)
                                .step_by(20.0)
                                .trailing_fill(true)
                                .suffix(" px preview width"),
                        );
                    }
                    SettingsTab::SourceControl => {
                        section(ui, "Safety");
                        ui.add(egui_material3::switch(&mut s.git_confirm_discard).text("Ask before discarding changes"));
                        ui.add_space(18.0);
                        section(ui, "Refresh");
                        ui.add(
                            egui::Slider::new(&mut s.git_refresh_secs, 1.0..=60.0)
                                .step_by(1.0)
                                .trailing_fill(true)
                                .suffix(" s between status checks"),
                        );
                        hint(ui, "Kiria also refreshes right after saving. Checks run in the background and are three times slower while the Git tab is hidden.");
                        ui.add_space(18.0);
                        section(ui, "History");
                        let mut n = s.git_history_limit as f32;
                        ui.add(egui::Slider::new(&mut n, 10.0..=500.0).step_by(10.0).trailing_fill(true).suffix(" commits shown"));
                        s.git_history_limit = n as u32;
                        hint(ui, "Needs the git command line tool on your PATH.");
                    }
                    SettingsTab::Media => {
                        section(ui, "Audio");
                        ui.add(egui::Slider::new(&mut s.media_volume, 0.0..=1.0).trailing_fill(true).custom_formatter(|v, _| format!("{:.0}% volume", v * 100.0)));
                        ui.add_space(6.0);
                        ui.add(egui_material3::switch(&mut s.media_autoplay).text("Start playing when an audio file opens"));
                        hint(ui, "Images (PNG, JPEG, GIF, WebP, BMP, ICO, SVG) and audio (MP3, WAV, OGG, FLAC, AAC) open in their own tab. Ctrl + scroll zooms an image.");
                    }
                    SettingsTab::Files => {
                        section(ui, "Discord Rich Presence");
                        ui.add(egui_material3::switch(&mut s.discord_rpc).text("Share my current workspace and file with Discord"));
                        hint(ui, "Opt-in and disabled by default. Shares the workspace name, active filename, and language through Discord's local IPC connection. No custom images are used.");
                        ui.add_space(18.0);
                        section(ui, "Autosave");
                        ui.add(egui_material3::switch(&mut s.autosave).text("Save files automatically"));
                        ui.add_space(8.0);
                        ui.add_enabled_ui(s.autosave, |ui| {
                            ui.add(
                                egui::Slider::new(&mut s.autosave_delay_secs, 1.0..=30.0)
                                    .step_by(1.0)
                                    .trailing_fill(true)
                                    .suffix(" s after your last edit"),
                            );
                        });
                        hint(ui, "Only files that already have a path are written. Untitled files are never written without asking.");
                        ui.add_space(18.0);
                        section(ui, "Unsaved files");
                        ui.add(egui_material3::switch(&mut s.hold_unsaved_files).text("Stop other programs saving over unsaved files"));
                        hint(ui, if cfg!(windows) {
                            "While a file has unsaved edits, other programs get an error if they try to save it. With autosave on this only lasts until the autosave."
                        } else {
                            "While a file has unsaved edits it is made read-only, so most editors refuse to save it. Some can force it. With autosave on this only lasts until the autosave."
                        });
                        ui.add_space(18.0);
                        section(ui, "Crash recovery");
                        hint(ui, "Unsaved changes are snapshotted in the background. If Kiria closes unexpectedly you are offered to restore them on the next start.");
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(storage::config_dir().display().to_string())
                                .monospace()
                                .size(12.0)
                                .color(c(ColorRole::OnSurfaceVariant)),
                        );
                    }
                    SettingsTab::About => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(36.0);
                            ui.add(
                                egui::Image::new(egui::include_image!("../assets/logo.svg"))
                                    .fit_to_exact_size(vec2(110.0, 110.0)),
                            );
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new("Kiria")
                                    .size(34.0)
                                    .strong()
                                    .color(c(ColorRole::Primary)),
                            );
                            ui.label(
                                RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                                    .color(c(ColorRole::OnSurfaceVariant)),
                            );
                            ui.add_space(20.0);
                            ui.label(RichText::new("made by Kwaita :3 thxx MalikHw for help :D").size(15.5));
                        });
                    }
                });
        });
    });
}

/// A small saturation/brightness square plus a hue bar.
fn hsv_picker(ui: &mut egui::Ui, hsva: &mut egui::ecolor::Hsva) -> bool {
    use egui::epaint::Mesh;
    let mut changed = false;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(230.0, 140.0), Sense::click_and_drag());
        if resp.dragged() || resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                hsva.s = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                hsva.v = 1.0 - ((p.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
                changed = true;
            }
        }
        let hue = Color32::from(egui::ecolor::Hsva::new(hsva.h, 1.0, 1.0, 1.0));
        let quad = |mesh: &mut Mesh, r: Rect, tl: Color32, tr: Color32, br: Color32, bl: Color32| {
            let i = mesh.vertices.len() as u32;
            mesh.colored_vertex(r.left_top(), tl);
            mesh.colored_vertex(r.right_top(), tr);
            mesh.colored_vertex(r.right_bottom(), br);
            mesh.colored_vertex(r.left_bottom(), bl);
            mesh.add_triangle(i, i + 1, i + 2);
            mesh.add_triangle(i, i + 2, i + 3);
        };
        let mut m = Mesh::default();
        quad(&mut m, rect, Color32::WHITE, hue, hue, Color32::WHITE);
        quad(&mut m, rect, Color32::TRANSPARENT, Color32::TRANSPARENT, Color32::BLACK, Color32::BLACK);
        ui.painter().add(egui::Shape::mesh(m));
        let outline = theme::color(ui.ctx(), ColorRole::Outline);
        ui.painter()
            .rect_stroke(rect, 4.0, egui::Stroke::new(1.0, outline), egui::StrokeKind::Inside);
        let knob = egui::pos2(
            rect.left() + hsva.s * rect.width(),
            rect.top() + (1.0 - hsva.v) * rect.height(),
        );
        ui.painter().circle_stroke(knob, 7.0, egui::Stroke::new(3.0, Color32::BLACK));
        ui.painter().circle_stroke(knob, 7.0, egui::Stroke::new(1.5, Color32::WHITE));

        let (bar, resp) = ui.allocate_exact_size(vec2(230.0, 16.0), Sense::click_and_drag());
        if resp.dragged() || resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                hsva.h = ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
                changed = true;
            }
        }
        let mut m = Mesh::default();
        let steps = 6;
        for k in 0..steps {
            let (a, b) = (k as f32 / steps as f32, (k + 1) as f32 / steps as f32);
            let seg = Rect::from_min_max(
                egui::pos2(bar.left() + a * bar.width(), bar.top()),
                egui::pos2(bar.left() + b * bar.width(), bar.bottom()),
            );
            let ca = Color32::from(egui::ecolor::Hsva::new(a, 1.0, 1.0, 1.0));
            let cb = Color32::from(egui::ecolor::Hsva::new(b.min(0.9999), 1.0, 1.0, 1.0));
            quad(&mut m, seg, ca, cb, cb, ca);
        }
        ui.painter().add(egui::Shape::mesh(m));
        ui.painter()
            .rect_stroke(bar, 4.0, egui::Stroke::new(1.0, outline), egui::StrokeKind::Inside);
        let x = bar.left() + hsva.h * bar.width();
        ui.painter().circle_stroke(
            egui::pos2(x, bar.center().y),
            8.0,
            egui::Stroke::new(2.5, Color32::WHITE),
        );
    });
    changed
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(RichText::new(title).strong().size(15.0));
    ui.add_space(6.0);
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let col = theme::color(ui.ctx(), ColorRole::OnSurfaceVariant);
    ui.add_space(4.0);
    ui.label(RichText::new(text).size(12.5).color(col));
}

fn appearance_page(ui: &mut egui::Ui, s: &mut Settings) {
    let ctx = ui.ctx().clone();
    section(ui, "Mode");
    ui.horizontal(|ui| {
        ui.selectable_value(&mut s.dark, true, "  Dark  ");
        ui.selectable_value(&mut s.dark, false, "  Light  ");
    });
    ui.add_space(18.0);

    section(ui, "Interface");
    ui.add(
        egui::Slider::new(&mut s.ui_scale, 0.8..=1.6)
            .step_by(0.05)
            .trailing_fill(true)
            .custom_formatter(|v, _| format!("{:.0}% interface size", v * 100.0)),
    );
    ui.add(egui_material3::switch(&mut s.show_status_bar).text("Show the status bar"));
    ui.add_space(18.0);

    section(ui, "Accent colour");
    hint(ui, "Every Material 3 colour (surfaces, containers, text, code colours) is generated from this one colour.");
    ui.add_space(8.0);

    ui.horizontal_wrapped(|ui| {
        for (name, rgb) in PRESETS {
            let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
            let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            ui.painter().circle_filled(rect.center(), 12.0, col);
            if s.seed == *rgb {
                ui.painter().circle_stroke(
                    rect.center(),
                    14.5,
                    egui::Stroke::new(2.0, theme::color(&ctx, ColorRole::OnSurface)),
                );
            }
            if resp.on_hover_text(*name).clicked() {
                s.seed = *rgb;
            }
        }
    });
    ui.add_space(10.0);

    // Picker state: (seed it was made from, picker colour, hex text).
    let state_id = Id::unique("kiria_accent_picker");
    let hex_of = |c: [u8; 3]| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
    let hsva_of = |c: [u8; 3]| egui::ecolor::Hsva::from(Color32::from_rgb(c[0], c[1], c[2]));
    let mut st: ([u8; 3], egui::ecolor::Hsva, String) = ui
        .data_mut(|d| d.get_temp(state_id))
        .unwrap_or_else(|| (s.seed, hsva_of(s.seed), hex_of(s.seed)));
    if st.0 != s.seed {
        // Changed from outside the picker (a preset or Reset).
        st = (s.seed, hsva_of(s.seed), hex_of(s.seed));
    }
    ui.horizontal_top(|ui| {
        if hsv_picker(ui, &mut st.1) {
            let c = Color32::from(st.1);
            s.seed = [c.r(), c.g(), c.b()];
            st.0 = s.seed;
            st.2 = hex_of(s.seed);
        }
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.label(RichText::new("Hex").size(12.5));
            let r = ui.add(
                egui::TextEdit::singleline(&mut st.2)
                    .desired_width(96.0)
                    .font(FontId::monospace(14.0)),
            );
            if r.changed() {
                let t = st.2.trim().trim_start_matches('#');
                if t.len() == 6 {
                    if let Ok(v) = u32::from_str_radix(t, 16) {
                        s.seed = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
                        st.0 = s.seed;
                        st.1 = hsva_of(s.seed);
                    }
                }
            }
            ui.add_space(10.0);
            if ui.button("Reset to Kiria red").clicked() {
                s.seed = storage::DEFAULT_SEED;
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(state_id, st));
    ui.add_space(12.0);

    section(ui, "Generated palette");
    ui.horizontal(|ui| {
        for (role, name) in [
            (ColorRole::Primary, "Primary"),
            (ColorRole::PrimaryContainer, "Primary container"),
            (ColorRole::Secondary, "Secondary"),
            (ColorRole::Tertiary, "Tertiary"),
            (ColorRole::SurfaceContainerHigh, "Surface"),
            (ColorRole::OnSurface, "Text"),
        ] {
            let (rect, resp) = ui.allocate_exact_size(vec2(44.0, 28.0), Sense::hover());
            ui.painter()
                .rect_filled(rect, 8.0, theme::color(&ctx, role));
            ui.painter().rect_stroke(
                rect,
                8.0,
                egui::Stroke::new(1.0, theme::color(&ctx, ColorRole::Outline)),
                egui::StrokeKind::Inside,
            );
            resp.on_hover_text(name);
        }
    });
}

impl App {
    fn show_dialog(&mut self, ctx: &egui::Context, dialog: Dialog) -> Option<Dialog> {
        let mut open = true;
        match dialog {
            Dialog::Settings => {
                let before = self.settings.clone();
                let settings = &mut self.settings;
                let tab = &mut self.settings_tab;
                let r = MaterialDialog::new(Id::unique("dlg_settings"), "Settings", &mut open)
                    .min_width(800.0)
                    .max_width(860.0)
                    .scrollable(false)
                    .content(|ui, _| settings_ui(ui, settings, tab))
                    .text_action("Close", || {})
                    .show(ctx);
                if self.settings != before {
                    self.apply_settings(ctx);
                }
                if r.closed() {
                    self.persist(true);
                    None
                } else {
                    Some(Dialog::Settings)
                }
            }
            Dialog::Shortcuts => {
                let rows: Vec<(&str, egui::KeyboardShortcut)> = vec![
                    ("Command palette", topbar::SC_PALETTE),
                    ("New file", topbar::SC_NEW),
                    ("Open file", topbar::SC_OPEN),
                    ("Open folder", topbar::SC_OPEN_FOLDER),
                    ("Save", topbar::SC_SAVE),
                    ("Save as", topbar::SC_SAVE_AS),
                    ("Close file", topbar::SC_CLOSE),
                    ("Find in file", topbar::SC_FIND),
                    ("Replace in file", topbar::SC_REPLACE),
                    ("Find in files", topbar::SC_FIND_FILES),
                    ("Settings", topbar::SC_SETTINGS),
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
                    None
                } else {
                    Some(Dialog::Shortcuts)
                }
            }
            Dialog::ConfirmClose(doc_id) => {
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
                    let idx = self.docs.iter().position(|d| d.id == doc_id);
                    match (reason, idx) {
                        (DialogCloseReason::Action(1), Some(i)) => self.close_doc(i),
                        (DialogCloseReason::Action(2), Some(i))
                            if self.save_doc(i) => {
                                self.close_doc(i);
                            }
                        _ => {}
                    }
                    None
                } else {
                    Some(Dialog::ConfirmClose(doc_id))
                }
            }
            Dialog::DiskChanged(doc_id) => {
                let i = self.docs.iter().position(|d| d.id == doc_id)?;
                if !self.docs[i].disk_conflict {
                    return None;
                }
                let name = self.docs[i].name();
                let exists = self.docs[i].path.as_ref().is_some_and(|p| p.exists());
                let text = if exists {
                    format!("“{name}” was changed by another program, and you have unsaved edits.")
                } else {
                    format!("“{name}” was deleted or moved, and you have it open with unsaved edits.")
                };
                let mut dialog = MaterialDialog::new(Id::unique("dlg_disk"), "File changed on disk", &mut open)
                    .supporting_text(text)
                    .text_action("Decide later", || {});
                if exists {
                    dialog = dialog.destructive_action("Use disk version", || {});
                }
                let r = dialog.filled_action("Save mine", || {}).show(ctx);
                let Some(reason) = r.close_reason else {
                    return Some(Dialog::DiskChanged(doc_id));
                };
                let save_mine = DialogCloseReason::Action(if exists { 2 } else { 1 });
                if reason == save_mine {
                    self.docs[i].keep_mine();
                    self.save_doc(i);
                } else if exists && reason == DialogCloseReason::Action(1) {
                    if let Err(e) = self.docs[i].reload_from_disk() {
                        self.say(format!("Could not reload: {e}"));
                    }
                }
                None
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
                    if reason == DialogCloseReason::Action(1) {
                        self.allow_quit = true;
                        storage::recovery_discard_own();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    None
                } else {
                    Some(Dialog::ConfirmQuit)
                }
            }
            Dialog::ConfirmDelete(path) => {
                let what = if path.is_dir() { "folder and everything in it" } else { "file" };
                let r = MaterialDialog::new(Id::unique("dlg_delete"), "Move to Trash?", &mut open)
                    .icon("delete")
                    .supporting_text(format!(
                        "“{}” (a {what}) will be moved to the Trash / Recycle Bin.",
                        display_name(&path)
                    ))
                    .text_action("Cancel", || {})
                    .destructive_action("Move to Trash", || {})
                    .show(ctx);
                if let Some(reason) = r.close_reason {
                    if reason == DialogCloseReason::Action(1) {
                        match self.delete_entry(&path) {
                            Ok(0) => self.say(format!("Moved {} to Trash", display_name(&path))),
                            Ok(_) => self.say(format!(
                                "Moved {} to Trash. Unsaved tabs were kept open.",
                                display_name(&path)
                            )),
                            Err(e) => self.say(format!("Could not move to Trash: {e}")),
                        }
                    }
                    None
                } else {
                    Some(Dialog::ConfirmDelete(path))
                }
            }
            Dialog::ConfirmDiscard(target) => {
                let (title, text) = match &target {
                    Some(c) => (
                        "Discard changes?",
                        format!(
                            "{} “{}”. This cannot be undone.",
                            if c.kind == git::ChangeKind::Untracked || c.kind == git::ChangeKind::Added {
                                "The new file will be deleted:"
                            } else {
                                "Your changes will be lost in"
                            },
                            c.path
                        ),
                    ),
                    None => (
                        "Discard all changes?",
                        format!(
                            "All {} changed files go back to the last commit, and new files are deleted. This cannot be undone.",
                            self.git.snap.changes.len()
                        ),
                    ),
                };
                let r = MaterialDialog::new(Id::unique("dlg_discard"), title, &mut open)
                    .icon("undo")
                    .supporting_text(text)
                    .text_action("Cancel", || {})
                    .destructive_action("Discard", || {})
                    .show(ctx);
                if let Some(reason) = r.close_reason {
                    if reason == DialogCloseReason::Action(1) {
                        self.perform_discard(ctx, target);
                    }
                    None
                } else {
                    Some(Dialog::ConfirmDiscard(target))
                }
            }
            Dialog::Prompt(mut p) => {
                let title = match p.kind {
                    PromptKind::NewFile => "New file",
                    PromptKind::NewFolder => "New folder",
                    PromptKind::Rename => "Rename",
                    PromptKind::NewBranch => "New branch",
                };
                let confirm = if p.kind == PromptKind::Rename { "Rename" } else { "Create" };
                let mut submit = false;
                let mut input = std::mem::take(&mut p.input);
                let mut fresh = p.fresh;
                let where_ = match (&p.kind, &p.target) {
                    (PromptKind::Rename, Some(t)) => format!("Rename “{}” to:", display_name(t)),
                    (PromptKind::NewBranch, _) => "Create and switch to a new branch:".to_string(),
                    _ => format!("In “{}”:", display_name(&p.dir)),
                };
                let r = MaterialDialog::new(Id::unique("dlg_prompt"), title, &mut open)
                    .content(|ui, _| {
                        ui.label(&where_);
                        ui.add_space(8.0);
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut input)
                                .hint_text("Name")
                                .desired_width(360.0)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        if fresh {
                            resp.request_focus();
                            fresh = false;
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            submit = true;
                        }
                    })
                    .text_action("Cancel", || {})
                    .filled_action(confirm, || {})
                    .show(ctx);
                p.input = input;
                p.fresh = fresh;
                let confirmed = matches!(r.close_reason, Some(DialogCloseReason::Action(1)));
                if submit || confirmed {
                    let result = match p.kind {
                        PromptKind::Rename => match &p.target {
                            Some(t) => self.rename_entry(t, &p.input),
                            None => Ok(()),
                        },
                        PromptKind::NewBranch => {
                            let name = p.input.trim().to_string();
                            match self.git.root().map(Path::to_path_buf) {
                                Some(root) if !name.is_empty() && !name.contains(char::is_whitespace) => {
                                    self.release_holds();
                                    self.git.start_op(ctx, "Creating branch…", move || OpDone {
                                        result: git::create_branch(&root, &name),
                                        touched: Touched::External,
                                        clear_message: false,
                                    });
                                    Ok(())
                                }
                                _ => Err("Branch names cannot be empty or contain spaces".to_string()),
                            }
                        }
                        kind => self.create_entry(kind, &p.dir, &p.input),
                    };
                    match result {
                        Ok(()) => None,
                        Err(e) => {
                            self.say(e);
                            Some(Dialog::Prompt(p))
                        }
                    }
                } else if r.close_reason.is_some() {
                    None
                } else {
                    Some(Dialog::Prompt(p))
                }
            }
            Dialog::Recover => {
                let names: Vec<String> = self
                    .recovered
                    .docs
                    .iter()
                    .map(|r| match &r.path {
                        Some(p) => display_name(Path::new(p)),
                        None => r.untitled_name.clone(),
                    })
                    .collect();
                let r = MaterialDialog::new(Id::unique("dlg_recover"), "Recover unsaved work?", &mut open)
                    .icon("history")
                    .dismiss_on_scrim(false)
                    .dismiss_on_escape(false)
                    .content(|ui, _| {
                        ui.label("Kiria did not close properly last time. These files had unsaved changes:");
                        ui.add_space(8.0);
                        for n in names.iter().take(8) {
                            ui.label(RichText::new(format!("•  {n}")).strong());
                        }
                        if names.len() > 8 {
                            ui.label(format!("…and {} more", names.len() - 8));
                        }
                    })
                    .text_action("Discard", || {})
                    .filled_action("Restore", || {})
                    .show(ctx);
                match r.close_reason {
                    Some(DialogCloseReason::Action(1)) => {
                        self.restore_recovered();
                        None
                    }
                    Some(DialogCloseReason::Action(0)) => {
                        self.recovered.delete();
                        None
                    }
                    _ => Some(Dialog::Recover),
                }
            }
        }
    }
}

// ------------------------------------------------------------------ main loop

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Remember the window geometry for the next start.
        let (inner, outer, maximized) = ctx.input(|i| {
            let v = i.viewport();
            (v.inner_rect, v.outer_rect, v.maximized.unwrap_or(false))
        });
        self.window.maximized = maximized;
        if !maximized {
            if let Some(r) = inner {
                self.window.size = [r.width(), r.height()];
            }
            if let Some(o) = outer {
                self.window.pos = Some([o.min.x, o.min.y]);
            }
        }

        // Window close button / Alt+F4 with unsaved work.
        if ctx.input(|i| i.viewport().close_requested()) && self.has_unsaved() && !self.allow_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::ConfirmQuit);
        }

        // Window title follows the active document.
        let title = match self.docs.get(self.active) {
            Some(d) => format!("{}{} — Kiria", if d.dirty { "● " } else { "" }, d.name()),
            None => "Kiria".to_owned(),
        };
        if title != self.last_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }

        let mut actions: Vec<Action> = Vec::new();
        if self.dialog.is_none() && self.palette.is_none() {
            actions.extend(self.shortcuts(&ctx));
            if self.find.open
                && self.tree_menu.is_none()
                && ctx.input(|i| i.key_pressed(Key::Escape))
            {
                self.close_find();
            }
        }

        // Top bar.
        self.search.refresh(&self.explorer, &self.docs);
        egui::Panel::top("kiria_topbar")
            .frame(topbar::frame(&ctx))
            .show(ui, |ui| {
                topbar::show(
                    ui,
                    &mut self.open_menu,
                    &mut self.search,
                    self.settings.dark,
                    self.settings.word_wrap,
                    &mut actions,
                );
            });

        // Palette.
        if let Some(st) = &mut self.palette {
            let mut cmds = self.palette_cmds.clone();
            if let Some(doc) = self.docs.get(self.active) {
                for sym in symbols::outline(doc.lang, &doc.text).into_iter().take(500) {
                    cmds.push(palette::Cmd {
                        title: format!("@ {}", sym.name),
                        icon: sym.icon,
                        shortcut: None,
                        action: Action::GoToLine(sym.line),
                    });
                }
            }
            for (i, f) in self.settings.recent_folders.iter().enumerate() {
                cmds.push(palette::Cmd {
                    title: format!("Open Recent: {}", display_name(Path::new(f))),
                    icon: "history",
                    shortcut: None,
                    action: Action::OpenRecent(i),
                });
            }
            match palette::show(&ctx, st, &cmds, &self.explorer.files, self.explorer.root.as_deref()) {
                palette::Outcome::Open => {}
                palette::Outcome::Close => self.palette = None,
                palette::Outcome::Run(a) => {
                    self.palette = None;
                    actions.push(a);
                }
                palette::Outcome::OpenFile(p) => {
                    self.palette = None;
                    self.open_path(&p);
                }
            }
        }
        for a in actions {
            self.handle(&ctx, a);
        }

        self.git_tick(&ctx);
        self.debugger.poll();
        self.discord_tick();
        if !self.settings.lsp_enabled {
            self.lsp.clear();
            self.clear_diagnostics();
        } else {
            let open = self.docs.iter().filter_map(|d| d.path.as_deref()).collect();
            self.lsp.retain_documents(&open);
            self.lsp_tick();
        }

        // Status bar.
        if self.settings.show_status_bar {
        egui::Panel::bottom("kiria_status")
            .exact_size(26.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::color(&ctx, ColorRole::SurfaceContainer))
                    .stroke(egui::Stroke::new(1.0, theme::color(&ctx, ColorRole::OutlineVariant))),
            )
            .show(ui, |ui| self.status_bar(ui));
        }

        // Explorer on the left.
        egui::Panel::left("kiria_explorer")
            .resizable(true)
            .default_size(270.0)
            .size_range(170.0..=560.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::color(&ctx, ColorRole::SurfaceContainerLow))
                    .inner_margin(Margin::symmetric(4, 0)),
            )
            .show(ui, |ui| self.sidebar(ui));
        self.tree_menu_ui(&ctx);
        self.branch_menu_ui(&ctx);

        // Editor area (split panes) in the middle.
        self.sync_active_if_needed();
        let mut late: Vec<Action> = Vec::new();
        egui::CentralPanel::no_frame().show(ui, |ui| {
            late = self.central(ui);
        });
        late.extend(std::mem::take(&mut self.queued));
        for a in late {
            self.handle(&ctx, a);
        }

        if let Some(d) = self.dialog.take() {
            self.dialog = self.show_dialog(&ctx, d);
        }
        self.completion_ui(&ctx);
        self.toast_ui(&ctx);

        self.background_work();
        self.persist(false);
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist(true);
        self.release_holds();
        storage::recovery_release();
    }
}
#[cfg(test)]
mod lsp_edit_tests {
    use super::apply_lsp_edits;
    use serde_json::json;

    fn edit(from: u64, to: u64, text: &str) -> serde_json::Value {
        json!({"range": {"start": {"line": 0, "character": from}, "end": {"line": 0, "character": to}}, "newText": text})
    }

    #[test]
    fn edits_apply_back_to_front_and_keep_insert_order() {
        let edits = [edit(0, 0, "a"), edit(0, 0, "b"), edit(0, 1, "X"), edit(2, 3, "Z")];
        assert_eq!(apply_lsp_edits("123", &edits), "abX2Z");
    }
}
