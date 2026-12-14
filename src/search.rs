//! Search behind the top-bar search field: file names, open buffers, and
//! (on Enter) the text of every file in the opened folder.

use std::fs;
use std::path::{Path, PathBuf};

use crate::docs::Doc;
use crate::explorer::Explorer;

const MAX_FILE_HITS: usize = 30;
const MAX_CONTENT_HITS: usize = 100;
const MAX_HITS_PER_FILE: usize = 8;
const MAX_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug)]
pub enum Target {
    Path(PathBuf),
    Doc(u64),
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub target: Target,
    /// `(line, start_char, len_chars)` for a text match; `None` for a file-name match.
    pub at: Option<(usize, usize, usize)>,
    pub title: String,
    pub detail: String,
}

#[derive(Default)]
pub struct SearchState {
    pub query: String,
    computed_for: String,
    files: Vec<Hit>,
    content: Vec<Hit>,
}

impl SearchState {
    /// Puts back the query the current hits were computed for.
    pub fn restore_query(&mut self) {
        self.query = self.computed_for.clone();
    }

    pub fn file_hits(&self) -> &[Hit] {
        &self.files
    }
    pub fn content_hits(&self) -> &[Hit] {
        &self.content
    }

    /// Hit at a suggestion index (files first, then matches).
    pub fn hit(&self, index: usize) -> Option<&Hit> {
        if index < self.files.len() {
            self.files.get(index)
        } else {
            self.content.get(index - self.files.len())
        }
    }

    /// Cheap, live search: file names plus the text of open buffers.
    pub fn refresh(&mut self, explorer: &Explorer, docs: &[Doc]) {
        if self.query == self.computed_for {
            return;
        }
        self.computed_for = self.query.clone();
        self.files.clear();
        self.content.clear();
        let q = self.query.trim();
        if q.is_empty() {
            return;
        }
        let q_lc = q.to_lowercase();
        let root = explorer.root.as_deref();

        for path in &explorer.files {
            if self.files.len() >= MAX_FILE_HITS {
                break;
            }
            let name = file_name(path);
            if name.to_lowercase().contains(&q_lc) {
                self.files.push(Hit {
                    target: Target::Path(path.clone()),
                    at: None,
                    title: name,
                    detail: relative(path, root),
                });
            }
        }

        if q.chars().count() >= 2 {
            for doc in docs {
                let title = doc.name();
                let target = Target::Doc(doc.id);
                let detail_base = doc
                    .path
                    .as_deref()
                    .map(|p| relative(p, root))
                    .unwrap_or_else(|| "unsaved".to_owned());
                scan_text(&doc.text, &q_lc, &target, &title, &detail_base, &mut self.content);
            }
        }
    }

    /// Full search (on Enter): also reads every file of the folder from disk.
    pub fn search_project(&mut self, explorer: &Explorer, docs: &[Doc]) {
        self.computed_for.clear();
        self.refresh(explorer, docs);
        let q_lc = self.query.trim().to_lowercase();
        if q_lc.chars().count() < 2 {
            return;
        }
        let root = explorer.root.as_deref();
        for path in &explorer.files {
            if self.content.len() >= MAX_CONTENT_HITS {
                break;
            }
            // Open buffers were already searched (and may differ from disk).
            if docs.iter().any(|d| d.path.as_deref() == Some(path.as_path())) {
                continue;
            }
            let Ok(meta) = fs::metadata(path) else { continue };
            if meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(text) = fs::read_to_string(path) else { continue };
            scan_text(
                &text,
                &q_lc,
                &Target::Path(path.clone()),
                &file_name(path),
                &relative(path, root),
                &mut self.content,
            );
        }
    }
}

fn scan_text(
    text: &str,
    q_lc: &str,
    target: &Target,
    title: &str,
    detail_base: &str,
    out: &mut Vec<Hit>,
) {
    let mut found = 0;
    for (line_no, line) in text.split('\n').enumerate() {
        if out.len() >= MAX_CONTENT_HITS || found >= MAX_HITS_PER_FILE {
            break;
        }
        let lower = line.to_lowercase();
        if let Some(byte) = lower.find(q_lc) {
            let start = lower[..byte].chars().count();
            let len = q_lc.chars().count();
            let snippet: String = line.trim().chars().take(90).collect();
            out.push(Hit {
                target: target.clone(),
                at: Some((line_no, start, len)),
                title: format!("{title}:{}", line_no + 1),
                detail: format!("{snippet}   ·   {detail_base}"),
            });
            found += 1;
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn relative(path: &Path, root: Option<&Path>) -> String {
    root.and_then(|r| path.strip_prefix(r).ok())
        .unwrap_or(path)
        .display()
        .to_string()
}
