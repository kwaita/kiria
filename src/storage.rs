//! Everything Kiria keeps on disk besides your own files:
//! settings, the last session, and crash-recovery snapshots.

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const DEFAULT_SEED: [u8; 3] = [0xD3, 0x2F, 0x2F];

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Kiria")
}

fn write_atomic(path: &Path, data: &[u8]) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = crate::fsutil::write_atomic(path, data);
}

// ------------------------------------------------------------------ settings

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub dark: bool,
    /// Seed colour all Material 3 tokens are generated from.
    pub seed: [u8; 3],
    pub font_size: f32,
    pub syntax_highlighting: bool,
    pub restore_session: bool,
    pub autosave: bool,
    pub autosave_delay_secs: f32,
    /// Stop other programs saving over files with unsaved edits here.
    pub hold_unsaved_files: bool,
    pub tab_spaces: bool,
    pub tab_width: u8,
    pub auto_indent: bool,
    pub auto_pair: bool,
    pub word_wrap: bool,

    // ---- editor
    pub show_line_numbers: bool,
    pub highlight_current_line: bool,
    /// Coloured bars in the gutter for added / changed / removed lines.
    pub show_change_markers: bool,
    /// Wavy red lines under invalid syntax.
    pub show_diagnostics: bool,
    pub indent_guides: bool,
    pub bracket_match: bool,
    pub trim_trailing_whitespace: bool,
    pub ensure_final_newline: bool,

    // ---- HTML tags
    pub html_auto_close: bool,
    pub html_close_on_slash: bool,
    pub html_self_close_void: bool,
    pub html_indent_between_tags: bool,

    // ---- Markdown
    pub md_sync_scroll: bool,
    pub md_preview_width: f32,

    // ---- Source control
    pub git_confirm_discard: bool,
    pub git_refresh_secs: f32,
    pub git_history_limit: u32,

    // ---- media
    pub media_volume: f32,
    pub media_autoplay: bool,

    // ---- window
    pub ui_scale: f32,
    /// Most recently opened folders, newest first.
    pub recent_folders: Vec<String>,
    pub html_emmet: bool,
    pub show_status_bar: bool,
    pub lsp_enabled: bool,
    /// Optional command and arguments used instead of the detected LSP server.
    pub lsp_server_command: String,
    pub debug_adapter_command: String,
    pub debug_launch_config: String,
    pub discord_rpc: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark: true,
            seed: DEFAULT_SEED,
            font_size: 14.5,
            syntax_highlighting: true,
            restore_session: true,
            autosave: true,
            autosave_delay_secs: 3.0,
            hold_unsaved_files: true,
            tab_spaces: true,
            tab_width: 4,
            auto_indent: true,
            auto_pair: true,
            word_wrap: false,
            show_line_numbers: true,
            highlight_current_line: true,
            show_change_markers: true,
            show_diagnostics: true,
            indent_guides: true,
            bracket_match: true,
            trim_trailing_whitespace: false,
            ensure_final_newline: false,
            html_auto_close: true,
            html_close_on_slash: true,
            html_self_close_void: false,
            html_indent_between_tags: true,
            md_sync_scroll: true,
            md_preview_width: 900.0,
            git_confirm_discard: true,
            git_refresh_secs: 3.0,
            git_history_limit: 60,
            media_volume: 0.8,
            media_autoplay: false,
            ui_scale: 1.0,
            recent_folders: Vec::new(),
            html_emmet: true,
            show_status_bar: true,
            lsp_enabled: true,
            lsp_server_command: String::new(),
            debug_adapter_command: String::new(),
            debug_launch_config: String::new(),
            discord_rpc: false,
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        config_dir().join("settings.json")
    }

    pub fn load() -> Self {
        fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .map(|mut s| {
                s.font_size = s.font_size.clamp(8.0, 40.0);
                s.autosave_delay_secs = s.autosave_delay_secs.clamp(1.0, 60.0);
                s.tab_width = s.tab_width.clamp(1, 8);
                s.md_preview_width = s.md_preview_width.clamp(480.0, 1600.0);
                s.git_refresh_secs = s.git_refresh_secs.clamp(1.0, 60.0);
                s.git_history_limit = s.git_history_limit.clamp(10, 500);
                s.media_volume = s.media_volume.clamp(0.0, 1.0);
                s.ui_scale = s.ui_scale.clamp(0.7, 2.0);
                s
            })
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            write_atomic(&Self::path(), &json);
        }
    }
}

// ------------------------------------------------------------------- session

#[derive(Serialize, Deserialize, Clone, PartialEq, Default, Debug)]
pub struct SessionDoc {
    pub path: String,
    /// Caret position in characters.
    pub cursor: usize,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Default, Debug)]
pub struct WindowState {
    pub size: [f32; 2],
    pub pos: Option<[f32; 2]>,
    pub maximized: bool,
}

/// A tab of the split layout, identified by its file (so it survives a restart).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum SessionTab {
    Doc(String),
    Preview(String),
    Media(String),
}

/// The split-pane tree as it was when Kiria closed.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum SessionNode {
    Pane {
        tabs: Vec<SessionTab>,
        active: usize,
    },
    Split {
        /// Children side by side (`false`: stacked).
        row: bool,
        frac: f32,
        a: Box<SessionNode>,
        b: Box<SessionNode>,
    },
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Default, Debug)]
#[serde(default)]
pub struct Session {
    /// Split layout; `None` in sessions saved by older versions.
    pub layout: Option<SessionNode>,
    /// Which pane (in left-to-right / top-to-bottom order) had focus.
    pub focused_pane: usize,
    pub root: Option<String>,
    pub docs: Vec<SessionDoc>,
    pub active: usize,
    pub expanded: Vec<String>,
    pub window: Option<WindowState>,
}

impl Session {
    fn path() -> PathBuf {
        config_dir().join("session.json")
    }

    pub fn load() -> Self {
        fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn save_json(json: &str) {
        write_atomic(&Self::path(), json.as_bytes());
    }

    fn path_for(root: &str) -> PathBuf {
        let h = crate::fsutil::hash(root.as_bytes());
        config_dir().join("sessions").join(format!("{h:016x}.json"))
    }

    /// The session last used with this folder, if there is one.
    pub fn load_for(root: &str) -> Option<Self> {
        fs::read_to_string(Self::path_for(root)).ok().and_then(|s| serde_json::from_str(&s).ok())
    }

    pub fn save_json_for(root: &str, json: &str) {
        write_atomic(&Self::path_for(root), json.as_bytes());
    }
}

/// Where the user's shortcut overrides live.
pub fn keybindings_path() -> PathBuf {
    config_dir().join("keybindings.json")
}

// ------------------------------------------------------------------ recovery

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RecoveredDoc {
    pub path: Option<String>,
    pub untitled_name: String,
    pub text: String,
    pub crlf: bool,
    #[serde(default)]
    pub cursor: usize,
    /// Hash of the file on disk that these edits were based on.
    #[serde(default)]
    pub disk: Option<u64>,
}

fn recovery_dir() -> PathBuf {
    config_dir().join("recovery")
}

/// A unique, stable file key for a document in this run of the app.
pub fn new_recovery_key(id: u64) -> String {
    format!("{:x}-{id}", start_nanos())
}

fn start_nanos() -> u128 {
    static START: OnceLock<u128> = OnceLock::new();
    *START.get_or_init(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    })
}

// Every running Kiria has its own folder `recovery/<instance>/`, plus a
// `recovery/<instance>.lock` it keeps locked for as long as it lives. Another
// instance only offers to recover folders whose lock is free (owner is gone).

fn instance_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| format!("{}-{}", start_nanos(), std::process::id()))
}

/// Opens and locks `path`. `None` means somebody else holds it.
fn try_claim(path: &Path) -> Option<File> {
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => None,
        // Locked, or a filesystem without locking support.
        _ => Some(file),
    }
}

fn own_dir() -> PathBuf {
    static LOCK: OnceLock<Option<File>> = OnceLock::new();
    let base = recovery_dir();
    LOCK.get_or_init(|| {
        let _ = fs::create_dir_all(&base);
        try_claim(&base.join(format!("{}.lock", instance_name())))
    });
    base.join(instance_name())
}

/// Where this instance notes the files it holds (see `hold`).
pub fn hold_notes_dir() -> PathBuf {
    own_dir()
}

pub fn recovery_write(key: &str, doc: &RecoveredDoc) {
    if let Ok(json) = serde_json::to_vec(doc) {
        write_atomic(&own_dir().join(format!("{key}.json")), &json);
    }
}

pub fn recovery_remove(key: &str) {
    let _ = fs::remove_file(recovery_dir().join(instance_name()).join(format!("{key}.json")));
}

/// Drops this instance's snapshots (quit without saving).
pub fn recovery_discard_own() {
    // Snapshots only: hold notes must survive until the holds are released.
    let own = recovery_dir().join(instance_name());
    for entry in fs::read_dir(own).into_iter().flatten().flatten() {
        if entry.path().extension().is_some_and(|x| x == "json") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// On a normal exit: removes our folder and lock if nothing is left in them.
pub fn recovery_release() {
    let base = recovery_dir();
    let dir = base.join(instance_name());
    // `remove_dir` only succeeds on an empty folder.
    if !dir.exists() || fs::remove_dir(&dir).is_ok() {
        let _ = fs::remove_file(base.join(format!("{}.lock", instance_name())));
    }
}

/// Snapshots left behind by instances that are no longer running. Their locks
/// are held while this value lives, so no second window offers them too.
#[derive(Default)]
pub struct Orphans {
    pub docs: Vec<RecoveredDoc>,
    files: Vec<PathBuf>,
    dirs: Vec<(PathBuf, File)>,
}

impl Orphans {
    /// Deletes exactly what was claimed (after restoring or discarding it).
    pub fn delete(&mut self) {
        for f in self.files.drain(..) {
            let _ = fs::remove_file(f);
        }
        for (dir, _lock) in self.dirs.drain(..) {
            let _ = fs::remove_dir_all(&dir);
            let _ = fs::remove_file(dir.with_extension("lock"));
        }
        self.docs.clear();
    }
}

pub fn recovery_claim() -> Orphans {
    claim_in(&recovery_dir(), instance_name())
}

fn claim_in(base: &Path, own: &str) -> Orphans {
    let mut out = Orphans::default();
    let Ok(read) = fs::read_dir(base) else {
        return out;
    };
    let mut entries: Vec<PathBuf> = read.flatten().map(|e| e.path()).collect();
    entries.sort();
    let is_json = |p: &Path| p.extension().is_some_and(|x| x == "json");
    let load = |p: &Path| {
        fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<RecoveredDoc>(&s).ok())
    };
    for path in entries {
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == own) {
                continue;
            }
            let Some(lock) = try_claim(&path.with_extension("lock")) else {
                continue; // still running
            };
            // It died holding files read-only: give them back.
            crate::hold::restore_left_behind(&path);
            let mut found: Vec<PathBuf> = fs::read_dir(&path)
                .map(|r| r.flatten().map(|e| e.path()).filter(|p| is_json(p)).collect())
                .unwrap_or_default();
            found.sort();
            let docs: Vec<_> = found.iter().filter_map(|p| load(p)).collect();
            if docs.is_empty() && found.is_empty() {
                let _ = fs::remove_dir_all(&path);
                let _ = fs::remove_file(path.with_extension("lock"));
            } else if !docs.is_empty() {
                out.docs.extend(docs);
                out.dirs.push((path, lock));
            }
        } else if is_json(&path) {
            // Written by an older Kiria, directly in `recovery/`.
            if let Some(d) = load(&path) {
                out.docs.push(d);
                out.files.push(path);
            }
        }
    }
    out
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn only_dead_instances_are_claimed() {
        let base = std::env::temp_dir().join(format!("kiria-rec-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let doc = RecoveredDoc {
            path: None,
            untitled_name: "u".into(),
            text: "t".into(),
            crlf: false,
            cursor: 0,
            disk: None,
        };
        for name in ["alive", "dead"] {
            fs::create_dir_all(base.join(name)).unwrap();
            fs::write(base.join(name).join("1.json"), serde_json::to_vec(&doc).unwrap()).unwrap();
        }
        let running = try_claim(&base.join("alive.lock")).unwrap();

        let mut first = claim_in(&base, "me");
        assert_eq!(first.docs.len(), 1);
        // A second window must not get the same snapshots.
        assert!(claim_in(&base, "other").docs.is_empty());
        first.delete();
        assert!(!base.join("dead").exists());
        assert!(base.join("alive/1.json").exists());

        drop(running);
        assert_eq!(claim_in(&base, "me").docs.len(), 1);
        let _ = fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn each_folder_keeps_its_own_session() {
        let root_a = format!("/tmp/kiria-test-a-{}", std::process::id());
        let root_b = format!("/tmp/kiria-test-b-{}", std::process::id());
        let mk = |tag: &str| Session { root: Some(tag.into()), active: 3, ..Session::default() };
        Session::save_json_for(&root_a, &mk("A").to_json());
        Session::save_json_for(&root_b, &mk("B").to_json());
        assert_eq!(Session::load_for(&root_a).unwrap().root.as_deref(), Some("A"));
        assert_eq!(Session::load_for(&root_b).unwrap().root.as_deref(), Some("B"));
        assert!(Session::load_for("/tmp/kiria-never-opened").is_none());
        let _ = fs::remove_file(Session::path_for(&root_a));
        let _ = fs::remove_file(Session::path_for(&root_b));
    }
}
