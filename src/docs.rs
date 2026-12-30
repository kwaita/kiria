//! Open documents (editor buffers).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::diagnostics::Diag;
use crate::diff::{self, LineDiff};
use crate::editing::Cur;
use crate::fsutil;
use crate::highlight::Lang;
use crate::hold::Hold;
use crate::storage::{self, RecoveredDoc};

/// Files larger than this are refused (the text widget is not built for them).
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let m = fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// A selection / scroll request applied on the next frame (in chars).
#[derive(Clone, Copy, Debug)]
pub struct Jump {
    pub start: usize,
    pub end: usize,
    /// Move the caret / selection there.
    pub select: bool,
    /// Give the editor keyboard focus.
    pub focus: bool,
}

pub struct Doc {
    /// Unique for the lifetime of the app; used for widget ids.
    pub id: u64,
    pub path: Option<PathBuf>,
    /// Name shown for documents that have no path yet.
    pub untitled_name: String,
    pub text: String,
    pub dirty: bool,
    /// The file used CRLF line endings; restored on save.
    pub crlf: bool,
    /// Hash of the file as last read or written; `None` if never on disk.
    pub disk: Option<u64>,
    /// Modification time and size then, to make polling cheap.
    disk_stamp: Option<(SystemTime, u64)>,
    /// Someone else changed or removed the file and the user has not decided yet.
    pub disk_conflict: bool,
    /// The conflict dialog has been shown for it.
    pub conflict_prompted: bool,
    /// Keeps other programs from saving while there are unsaved edits.
    hold: Option<Hold>,
    hold_retry: Option<Instant>,
    pub jump: Option<Jump>,
    pub lang: Lang,
    /// Bumped on every edit.
    pub rev: u64,
    pub last_edit: Option<Instant>,
    /// Revision last written to the crash-recovery folder.
    pub snapshot_rev: Option<u64>,
    pub last_snapshot: Option<Instant>,
    pub recovery_key: String,
    /// Caret position in chars (kept up to date by the editor).
    pub cursor_char: usize,
    /// The text as it was when the file was opened (for change markers).
    pub baseline: Option<String>,
    /// The file as it is at Git's HEAD; preferred over `baseline` when set.
    pub git_base: Option<String>,
    /// A message for the status toast (set by the editor, shown by the app).
    pub notice: Option<String>,
    /// Extra cursors besides the one egui's text widget owns.
    pub extra: Vec<Cur>,
    diff: Option<(u64, usize, Arc<LineDiff>)>,
    pub diag: Option<(u64, usize, Arc<Vec<Diag>>)>,
    pub pos_cache: Option<(usize, u64, (usize, usize))>,
}

impl Doc {
    fn base(id: u64, path: Option<PathBuf>, text: String, crlf: bool) -> Self {
        let lang = Lang::from_path(path.as_deref());
        Self {
            id,
            path,
            untitled_name: String::new(),
            text,
            dirty: false,
            crlf,
            disk: None,
            disk_stamp: None,
            disk_conflict: false,
            conflict_prompted: false,
            hold: None,
            hold_retry: None,
            jump: None,
            lang,
            rev: 0,
            last_edit: None,
            snapshot_rev: None,
            last_snapshot: None,
            recovery_key: storage::new_recovery_key(id),
            cursor_char: 0,
            baseline: None,
            git_base: None,
            notice: None,
            extra: Vec::new(),
            diff: None,
            diag: None,
            pos_cache: None,
        }
    }

    pub fn untitled(id: u64, n: u32) -> Self {
        let mut d = Self::base(id, None, String::new(), false);
        d.untitled_name = format!("Untitled-{n}");
        d
    }

    pub fn open(id: u64, path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        if meta.len() > MAX_FILE_BYTES {
            return Err(io::Error::other("file is larger than 8 MB"));
        }
        let stamp = stamp(path);
        let bytes = fs::read(path)?;
        let disk = fsutil::hash(&bytes);
        let raw =
            String::from_utf8(bytes).map_err(|_| io::Error::other("not a UTF-8 text file"))?;
        let crlf = raw.contains("\r\n");
        let text = if crlf { raw.replace("\r\n", "\n") } else { raw };
        let mut d = Self::base(id, Some(path.to_path_buf()), text, crlf);
        d.baseline = Some(d.text.clone());
        d.disk = Some(disk);
        d.disk_stamp = stamp;
        Ok(d)
    }

    /// A document rebuilt from a crash-recovery snapshot (always dirty).
    pub fn from_recovered(id: u64, n: u32, r: RecoveredDoc) -> Self {
        let mut d = Self::base(id, r.path.map(PathBuf::from), r.text, r.crlf);
        if d.path.is_none() {
            d.untitled_name = if r.untitled_name.is_empty() {
                format!("Untitled-{n}")
            } else {
                r.untitled_name
            };
        }
        d.cursor_char = r.cursor;
        // Compare against what is on disk, if the file still exists.
        let on_disk = d.path.as_ref().and_then(|p| fs::read_to_string(p).ok());
        d.baseline = on_disk.as_ref().map(|t| t.replace("\r\n", "\n"));
        d.touch();
        d.disk = r.disk;
        if d.path.is_some() {
            let now = on_disk.as_ref().map(|t| fsutil::hash(t.as_bytes()));
            d.disk_conflict = match r.disk {
                // Changed or removed since these edits were made.
                Some(then) => now != Some(then),
                // Old snapshot: we cannot tell, so ask unless they agree.
                None => d.baseline.as_ref().is_some_and(|b| *b != d.text),
            };
            if !d.disk_conflict {
                d.disk = now;
            }
        }
        d
    }

    pub fn name(&self) -> String {
        match &self.path {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string()),
            None => self.untitled_name.clone(),
        }
    }

    /// Marks the buffer as edited.
    pub fn touch(&mut self) {
        self.dirty = true;
        self.rev += 1;
        self.last_edit = Some(Instant::now());
    }

    /// The bytes a save would write.
    fn encoded(&self) -> Vec<u8> {
        if self.crlf {
            self.text.replace('\n', "\r\n").into_bytes()
        } else {
            self.text.clone().into_bytes()
        }
    }

    /// Writes the buffer to `path` and adopts it as the document's path.
    ///
    /// Refuses to overwrite our own file if someone else changed or removed it;
    /// see [`Self::keep_mine`].
    pub fn save_to(&mut self, path: &Path) -> io::Result<()> {
        // Our own save must get through.
        self.release_hold();
        let data = self.encoded();
        if self.path.as_deref() == Some(path) {
            let blocked = self.disk_conflict
                || self.disk.is_some_and(|known| match fs::read(path) {
                    Ok(now) => fsutil::hash(&now) != known && now != data,
                    Err(e) => e.kind() == io::ErrorKind::NotFound,
                });
            if blocked {
                self.disk_conflict = true;
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "the file changed on disk"));
            }
        }
        fsutil::write_atomic(path, &data)?;
        self.path = Some(path.to_path_buf());
        self.lang = Lang::from_path(Some(path));
        self.diag = None;
        self.dirty = false;
        self.last_edit = None;
        self.snapshot_rev = None;
        self.disk = Some(fsutil::hash(&data));
        self.disk_stamp = stamp(path);
        self.disk_conflict = false;
        self.conflict_prompted = false;
        storage::recovery_remove(&self.recovery_key);
        Ok(())
    }

    /// Takes or drops the hold to match the document's state. Called every
    /// frame, so it does nothing when already right.
    pub fn sync_hold(&mut self, enabled: bool) {
        let path = match &self.path {
            Some(p) if enabled && self.dirty => p,
            _ => return self.release_hold(),
        };
        if self.hold.as_ref().is_some_and(|h| h.path() == path) {
            return;
        }
        self.hold = None;
        // A missing or foreign file fails every time: do not hammer it.
        if self.hold_retry.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.hold = Hold::acquire(path, &storage::hold_notes_dir()).ok().flatten();
        self.hold_retry = self.hold.is_none().then(Instant::now);
    }

    pub fn release_hold(&mut self) {
        self.hold = None;
        self.hold_retry = None;
    }

    /// The user chose their version: the next save may overwrite what is there.
    pub fn keep_mine(&mut self) {
        let Some(path) = &self.path else { return };
        self.disk = fs::read(path).ok().map(|b| fsutil::hash(&b));
        self.disk_stamp = stamp(path);
        self.disk_conflict = false;
        self.conflict_prompted = false;
    }

    /// Looks for changes made by other programs. A document without unsaved
    /// edits is reloaded; one with edits is flagged as a conflict.
    /// Returns true if it was reloaded.
    pub fn poll_disk(&mut self) -> bool {
        let (Some(path), Some(known)) = (self.path.clone(), self.disk) else {
            return false;
        };
        let now = stamp(&path);
        if now.is_some() && now == self.disk_stamp {
            return false;
        }
        self.disk_stamp = now;
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                if e.kind() == io::ErrorKind::NotFound {
                    self.disk_conflict = true;
                }
                return false;
            }
        };
        let hash = fsutil::hash(&bytes);
        if hash != known {
            self.release_hold();
        }
        if hash == known {
            // Touched, or changed back.
            self.disk_conflict = false;
            self.conflict_prompted = false;
            return false;
        }
        if bytes == self.encoded() {
            self.disk = Some(hash);
            self.disk_conflict = false;
            self.dirty = false;
            self.last_edit = None;
            storage::recovery_remove(&self.recovery_key);
            return false;
        }
        if !self.dirty && self.reload_from_disk().is_ok() {
            return true;
        }
        self.disk_conflict = true;
        self.conflict_prompted = false;
        false
    }

    /// Sets what the gutter markers compare against (HEAD text from Git).
    pub fn set_git_base(&mut self, base: Option<String>) {
        if self.git_base != base {
            self.git_base = base;
            self.diff = None;
        }
    }

    /// Re-reads the file from disk, dropping unsaved edits.
    pub fn reload_from_disk(&mut self) -> io::Result<()> {
        let path = self.path.clone().ok_or_else(|| io::Error::other("no path"))?;
        let stamp = stamp(&path);
        let bytes = fs::read(&path)?;
        let disk = fsutil::hash(&bytes);
        let raw = String::from_utf8(bytes).map_err(|_| io::Error::other("not a UTF-8 text file"))?;
        self.crlf = raw.contains("\r\n");
        self.text = if self.crlf { raw.replace("\r\n", "\n") } else { raw };
        self.baseline = Some(self.text.clone());
        self.extra.clear();
        self.dirty = false;
        self.last_edit = None;
        self.snapshot_rev = None;
        self.rev += 1;
        self.diff = None;
        self.diag = None;
        self.disk = Some(disk);
        self.disk_stamp = stamp;
        self.disk_conflict = false;
        self.conflict_prompted = false;
        storage::recovery_remove(&self.recovery_key);
        Ok(())
    }

    /// Trims trailing whitespace and/or guarantees a final newline.
    /// Returns true when the text changed.
    pub fn normalize_for_save(&mut self, trim: bool, final_newline: bool) -> bool {
        let mut out = if trim {
            let mut o = String::with_capacity(self.text.len());
            for (i, line) in self.text.split('\n').enumerate() {
                if i > 0 {
                    o.push('\n');
                }
                o.push_str(line.trim_end_matches([' ', '\t']));
            }
            o
        } else {
            self.text.clone()
        };
        if final_newline && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if out == self.text {
            return false;
        }
        self.text = out;
        self.extra.clear();
        self.touch();
        true
    }

    /// Line changes against the baseline (cached per revision).
    pub fn line_diff(&mut self) -> Option<Arc<LineDiff>> {
        let base = self.git_base.as_ref().or(self.baseline.as_ref())?;
        let key = (self.rev, self.text.len());
        if let Some((r, l, d)) = &self.diff {
            if (*r, *l) == key {
                return Some(d.clone());
            }
        }
        let d = Arc::new(diff::compute(base, &self.text));
        self.diff = Some((key.0, key.1, d.clone()));
        Some(d)
    }

    /// Syntax problems (char offsets), cached per revision.
    pub fn diagnostics(&mut self, lang: Lang) -> Arc<Vec<Diag>> {
        let key = (self.rev, self.text.len());
        if let Some((r, l, d)) = &self.diag {
            if (*r, *l) == key {
                return d.clone();
            }
        }
        let mut v = if self.text.len() > 600_000 { Vec::new() } else { crate::diagnostics::check(lang, &self.text) };
        v.sort_by_key(|d| d.start);
        v.truncate(200);
        if !v.is_empty() {
            // Byte offsets -> char offsets, in one pass.
            let mut map = vec![0usize; self.text.len() + 1];
            let mut n = 0;
            for (i, c) in self.text.char_indices() {
                for k in 0..c.len_utf8() {
                    map[i + k] = n;
                }
                n += 1;
            }
            map[self.text.len()] = n;
            for d in &mut v {
                d.start = map[d.start.min(self.text.len())];
                d.end = map[d.end.min(self.text.len())].max(d.start);
            }
        }
        let a = Arc::new(v);
        self.diag = Some((key.0, key.1, a.clone()));
        a
    }

    /// 1-based (line, column) of char index `idx`, cached.
    pub fn line_col(&mut self, idx: usize) -> (usize, usize) {
        if let Some((i, r, v)) = self.pos_cache {
            if i == idx && r == self.rev {
                return v;
            }
        }
        let (mut line, mut col) = (1usize, 1usize);
        for c in self.text.chars().take(idx) {
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        self.pos_cache = Some((idx, self.rev, (line, col)));
        (line, col)
    }

    pub fn snapshot(&self) -> RecoveredDoc {
        RecoveredDoc {
            path: self.path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            untitled_name: self.untitled_name.clone(),
            text: self.text.clone(),
            crlf: self.crlf,
            cursor: self.cursor_char,
            disk: self.disk,
        }
    }
}

#[cfg(test)]
mod disk_tests {
    use super::*;

    fn file(name: &str, text: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("kiria-doc-{name}-{}", std::process::id()));
        fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn save_refuses_to_overwrite_an_outside_change() {
        let p = file("conflict", "one\n");
        let mut d = Doc::open(1, &p).unwrap();
        d.text = "mine\n".into();
        d.touch();
        fs::write(&p, "theirs\n").unwrap();
        assert!(d.save_to(&p).is_err());
        assert!(d.disk_conflict && d.dirty);
        assert_eq!(fs::read_to_string(&p).unwrap(), "theirs\n");
        d.keep_mine();
        d.save_to(&p).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "mine\n");
        let _ = fs::remove_file(p);
    }

    #[test]
    fn clean_documents_reload_and_deleted_files_are_not_recreated() {
        let p = file("poll", "one\r\n");
        let mut d = Doc::open(2, &p).unwrap();
        fs::write(&p, "a longer line\r\n").unwrap();
        assert!(d.poll_disk());
        assert_eq!(d.text, "a longer line\n");

        fs::remove_file(&p).unwrap();
        assert!(!d.poll_disk());
        d.touch();
        assert!(d.save_to(&p).is_err());
        assert!(!p.exists());
    }

    #[test]
    fn recovered_edits_over_a_newer_file_are_a_conflict() {
        let p = file("recovered", "old\n");
        let mut d = Doc::open(3, &p).unwrap();
        d.text = "unsaved\n".into();
        d.touch();
        let snapshot = d.snapshot();
        assert!(!Doc::from_recovered(4, 1, snapshot.clone()).disk_conflict);
        fs::write(&p, "newer\n").unwrap();
        assert!(Doc::from_recovered(5, 1, snapshot).disk_conflict);
        let _ = fs::remove_file(p);
    }
}
