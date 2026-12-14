//! The folder / file tree shown on the left.

use std::fs;
use std::path::{Path, PathBuf};

use egui_material3::{TreeViewItem, TreeViewState};

/// Directories that are never listed (build output, VCS data, dependencies).
const IGNORED_DIRS: &[&str] = &[".git", "target", "node_modules", ".hg", ".svn"];
const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 20_000;

pub struct Explorer {
    pub root: Option<PathBuf>,
    /// Every file shown in the tree (used by search).
    pub files: Vec<PathBuf>,
    pub items: Vec<TreeViewItem>,
    pub state: TreeViewState,
}

impl Explorer {
    pub fn empty() -> Self {
        Self {
            root: None,
            files: Vec::new(),
            items: Vec::new(),
            state: TreeViewState::new(),
        }
    }

    /// Scans `root` and shows it as the single top-level, expanded node.
    pub fn open_folder(&mut self, root: &Path) {
        let mut budget = MAX_ENTRIES;
        let mut files = Vec::new();
        let children = scan(root, 0, &mut budget, &mut files);
        self.files = files;
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        let mut top = TreeViewItem::new(id_of(root), name)
            .icon("folder_open")
            .selectable(false);
        top.children = children;
        self.items = vec![top];
        self.state = TreeViewState::new();
        self.state.set_expanded(&id_of(root), true);
        self.root = Some(root.to_path_buf());
    }

    pub fn refresh(&mut self) {
        if let Some(root) = self.root.clone() {
            let expanded = self.state.expanded.clone();
            let selected = self.state.selected.clone();
            self.open_folder(&root);
            self.state.expanded = expanded;
            self.state.selected = selected;
        }
    }

    /// Marks `path` as the only selected file and expands its parents.
    pub fn reveal(&mut self, path: Option<&Path>) {
        self.state.selected.clear();
        let (Some(path), Some(root)) = (path, self.root.as_ref()) else {
            return;
        };
        if !path.starts_with(root) {
            return;
        }
        let mut parent = path.parent();
        while let Some(p) = parent {
            self.state.set_expanded(&id_of(p), true);
            if p == root {
                break;
            }
            parent = p.parent();
        }
        self.state.set_selected(&id_of(path), true);
    }

    /// Makes `path` the only selected row (no expanding).
    pub fn select_only(&mut self, path: Option<&Path>) {
        self.state.selected.clear();
        if let Some(p) = path {
            self.state.set_selected(&id_of(p), true);
        }
    }

    /// The file whose row was newly selected by a click this frame, if any.
    /// `current` is the file that was selected before the click.
    pub fn clicked_file(&self, current: Option<&Path>) -> Option<PathBuf> {
        let current = current.map(id_of);
        self.state
            .selected
            .iter()
            .filter(|(_, on)| **on)
            .map(|(id, _)| id)
            .find(|id| Some(id.as_str()) != current.as_deref())
            .map(PathBuf::from)
    }
}

pub fn id_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn scan(
    dir: &Path,
    depth: usize,
    budget: &mut usize,
    files_out: &mut Vec<PathBuf>,
) -> Vec<TreeViewItem> {
    if depth >= MAX_DEPTH {
        return Vec::new();
    }
    let Ok(read) = fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        // `file_type` does not follow symlinks, which avoids symlink loops.
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if IGNORED_DIRS.contains(&name.as_str()) {
                continue;
            }
            dirs.push((name, path));
        } else if kind.is_file() || (kind.is_symlink() && path.is_file()) {
            files.push((name, path));
        }
    }
    let key = |a: &(String, PathBuf), b: &(String, PathBuf)| {
        a.0.to_lowercase().cmp(&b.0.to_lowercase())
    };
    dirs.sort_by(key);
    files.sort_by(key);

    let mut out = Vec::with_capacity(dirs.len() + files.len());
    for (name, path) in dirs {
        if *budget == 0 {
            return out;
        }
        *budget -= 1;
        let mut item = TreeViewItem::new(id_of(&path), name)
            .icon("folder")
            // Folders are not "selected"; a click on the row expands/collapses.
            .selectable(false);
        item.children = scan(&path, depth + 1, budget, files_out);
        out.push(item);
    }
    for (name, path) in files {
        if *budget == 0 {
            return out;
        }
        *budget -= 1;
        let icon = file_icon(&name);
        files_out.push(path.clone());
        out.push(TreeViewItem::new(id_of(&path), name).icon(icon));
    }
    out
}

fn file_icon(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "go" | "java" | "kt" | "py" | "js" | "ts"
        | "tsx" | "jsx" | "cs" | "rb" | "php" | "swift" | "lua" | "zig" | "html" | "css"
        | "scss" => "code",
        "json" | "toml" | "yaml" | "yml" | "xml" | "ini" | "cfg" => "data_object",
        "sh" | "bash" | "zsh" | "bat" | "ps1" => "terminal",
        "md" | "txt" | "rst" => "article",
        _ => "description",
    }
}
