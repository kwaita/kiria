//! Open documents (editor buffers).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::diff::{self, LineDiff};
use crate::editing::Cur;
use crate::highlight::Lang;
use crate::storage::{self, RecoveredDoc};

/// Files larger than this are refused (the text widget is not built for them).
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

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
    /// Extra cursors besides the one egui's text widget owns.
    pub extra: Vec<Cur>,
    diff: Option<(u64, usize, Arc<LineDiff>)>,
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
            jump: None,
            lang,
            rev: 0,
            last_edit: None,
            snapshot_rev: None,
            last_snapshot: None,
            recovery_key: storage::new_recovery_key(id),
            cursor_char: 0,
            baseline: None,
            extra: Vec::new(),
            diff: None,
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
        let bytes = fs::read(path)?;
        let raw =
            String::from_utf8(bytes).map_err(|_| io::Error::other("not a UTF-8 text file"))?;
        let crlf = raw.contains("\r\n");
        let text = if crlf { raw.replace("\r\n", "\n") } else { raw };
        let mut d = Self::base(id, Some(path.to_path_buf()), text, crlf);
        d.baseline = Some(d.text.clone());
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
        d.baseline = d
            .path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|t| t.replace("\r\n", "\n"));
        d.touch();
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

    /// Writes the buffer to `path` and adopts it as the document's path.
    pub fn save_to(&mut self, path: &Path) -> io::Result<()> {
        if self.crlf {
            fs::write(path, self.text.replace('\n', "\r\n"))?;
        } else {
            fs::write(path, &self.text)?;
        }
        self.path = Some(path.to_path_buf());
        self.lang = Lang::from_path(Some(path));
        self.dirty = false;
        self.last_edit = None;
        self.snapshot_rev = None;
        storage::recovery_remove(&self.recovery_key);
        Ok(())
    }

    /// Line changes against the baseline (cached per revision).
    pub fn line_diff(&mut self) -> Option<Arc<LineDiff>> {
        let base = self.baseline.as_ref()?;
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
        }
    }
}
