//! The folder / file tree shown on the left.
//!
//! A custom tree (rather than a stock widget) so rows can carry Git badges,
//! be dragged onto folders, and refresh by themselves when files appear.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Align2, Color32, FontId, Rect, Sense};
use egui_material3::{material_symbol::material_symbol_text, ColorRole};

use crate::git::{Change, ChangeKind};
use crate::theme;

/// Directories that are never listed (build output, VCS data, dependencies).
const IGNORED_DIRS: &[&str] = &[".git", "target", "node_modules", ".hg", ".svn"];
const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 20_000;
const ROW_H: f32 = 28.0;
const INDENT: f32 = 14.0;
const WATCH_EVERY: Duration = Duration::from_millis(1200);

pub const GREEN: Color32 = Color32::from_rgb(0x4C, 0xAF, 0x50);
pub const AMBER: Color32 = Color32::from_rgb(0xE5, 0xC0, 0x7B);
pub const RED: Color32 = Color32::from_rgb(0xE5, 0x39, 0x35);

#[derive(Clone)]
pub struct Node {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub children: Vec<Node>,
}

struct Scanned {
    nodes: Vec<Node>,
    files: Vec<PathBuf>,
}

/// What the tree wants the app to do after a frame.
#[derive(Default)]
pub struct TreeOut {
    /// A file row was clicked.
    pub clicked: Option<PathBuf>,
    /// Right click: pointer position and the row under it (`None` = empty space).
    pub context: Option<(egui::Pos2, Option<PathBuf>)>,
    /// A row was dragged onto a folder: (source, destination folder).
    pub moved: Option<(PathBuf, PathBuf)>,
}

pub struct Explorer {
    pub root: Option<PathBuf>,
    /// Every file shown in the tree (used by search).
    pub files: Vec<PathBuf>,
    nodes: Vec<Node>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    /// Git state of files and of the folders above them.
    badges: HashMap<PathBuf, ChangeKind>,
    dir_marks: HashMap<PathBuf, ChangeKind>,
    // --- auto refresh
    fingerprint: u64,
    last_check: Instant,
    check_rx: Option<Receiver<u64>>,
    scan_rx: Option<Receiver<Scanned>>,
    // --- drag and drop
    drag_src: Option<PathBuf>,
}

impl Explorer {
    pub fn empty() -> Self {
        Self {
            root: None,
            files: Vec::new(),
            nodes: Vec::new(),
            expanded: HashSet::new(),
            selected: None,
            badges: HashMap::new(),
            dir_marks: HashMap::new(),
            fingerprint: 0,
            last_check: Instant::now(),
            check_rx: None,
            scan_rx: None,
            drag_src: None,
        }
    }

    /// Scans `root` and shows it as the single top-level, expanded node.
    pub fn open_folder(&mut self, root: &Path) {
        let s = scan_all(root);
        self.files = s.files;
        self.nodes = s.nodes;
        self.expanded.clear();
        self.expanded.insert(root.to_path_buf());
        self.selected = None;
        self.root = Some(root.to_path_buf());
        self.fingerprint = fingerprint(root, &self.expanded);
        self.check_rx = None;
        self.scan_rx = None;
    }

    /// Rescans now (keeping what is expanded / selected).
    pub fn refresh(&mut self) {
        if let Some(root) = self.root.clone() {
            let s = scan_all(&root);
            self.files = s.files;
            self.nodes = s.nodes;
            self.fingerprint = fingerprint(&root, &self.expanded);
        }
    }

    pub fn expanded_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.expanded.iter()
    }

    pub fn set_expanded(&mut self, path: &Path, on: bool) {
        if on {
            self.expanded.insert(path.to_path_buf());
        } else {
            self.expanded.remove(path);
        }
    }

    /// Marks `path` as the only selected file and expands its parents.
    pub fn reveal(&mut self, path: Option<&Path>) {
        self.selected = None;
        let (Some(path), Some(root)) = (path, self.root.as_ref()) else {
            return;
        };
        if !path.starts_with(root) {
            return;
        }
        let mut parent = path.parent();
        while let Some(p) = parent {
            self.expanded.insert(p.to_path_buf());
            if p == root {
                break;
            }
            parent = p.parent();
        }
        self.selected = Some(path.to_path_buf());
    }

    /// Feeds Git's changed files in, to draw `U` / `M` badges.
    pub fn set_git(&mut self, repo_root: Option<&Path>, changes: &[Change]) {
        self.badges.clear();
        self.dir_marks.clear();
        let (Some(repo), Some(root)) = (repo_root, self.root.clone()) else { return };
        let canon_root = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        for c in changes {
            let abs = repo.join(&c.path);
            let Ok(rel) = abs.strip_prefix(&canon_root) else { continue };
            let mine = root.join(rel);
            if c.kind != ChangeKind::Deleted {
                self.badges.insert(mine.clone(), c.kind);
            }
            // Mark the folders above it, keeping the "strongest" colour.
            let mut dir = mine.parent();
            while let Some(d) = dir {
                let e = self.dir_marks.entry(d.to_path_buf()).or_insert(c.kind);
                if rank(c.kind) > rank(*e) {
                    *e = c.kind;
                }
                if d == root {
                    break;
                }
                dir = d.parent();
            }
        }
    }

    /// Looks for new / removed files in the background and rescans when needed.
    fn watch(&mut self, ctx: &egui::Context) {
        let Some(root) = self.root.clone() else { return };
        if let Some(rx) = &self.scan_rx {
            if let Ok(s) = rx.try_recv() {
                self.files = s.files;
                self.nodes = s.nodes;
                self.scan_rx = None;
                ctx.request_repaint();
            }
        }
        if let Some(rx) = &self.check_rx {
            if let Ok(fp) = rx.try_recv() {
                self.check_rx = None;
                if fp != self.fingerprint && self.scan_rx.is_none() {
                    self.fingerprint = fp;
                    let (tx, rx) = channel();
                    let r = root.clone();
                    let c = ctx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(scan_all(&r));
                        c.request_repaint();
                    });
                    self.scan_rx = Some(rx);
                }
            }
        }
        if self.check_rx.is_none() && self.scan_rx.is_none() && self.last_check.elapsed() >= WATCH_EVERY {
            self.last_check = Instant::now();
            let (tx, rx) = channel();
            let ex = self.expanded.clone();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(fingerprint(&root, &ex));
                c.request_repaint();
            });
            self.check_rx = Some(rx);
        }
        ctx.request_repaint_after(WATCH_EVERY);
    }

    /// Draws the tree. Folders toggle by themselves; the rest is reported.
    pub fn ui(&mut self, ui: &mut egui::Ui) -> TreeOut {
        let ctx = ui.ctx().clone();
        self.watch(&ctx);
        let mut out = TreeOut::default();

        // Flatten what is visible.
        let mut rows: Vec<(usize, &Node)> = Vec::new();
        fn walk<'a>(nodes: &'a [Node], depth: usize, ex: &HashSet<PathBuf>, out: &mut Vec<(usize, &'a Node)>) {
            for n in nodes {
                out.push((depth, n));
                if n.is_dir && ex.contains(&n.path) {
                    walk(&n.children, depth + 1, ex, out);
                }
            }
        }
        let root_node;
        if let Some(root) = &self.root {
            root_node = Node {
                name: root
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| root.display().to_string()),
                path: root.clone(),
                is_dir: true,
                children: Vec::new(),
            };
            rows.push((0, &root_node));
            if self.expanded.contains(root) {
                walk(&self.nodes, 1, &self.expanded, &mut rows);
            }
        }

        let c = |r| theme::color(&ctx, r);
        let on_surface = c(ColorRole::OnSurface);
        let muted = c(ColorRole::OnSurfaceVariant);
        let mut toggle: Option<PathBuf> = None;
        let mut drop_target: Option<PathBuf> = None;
        let mut drag_started: Option<PathBuf> = None;
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let released = ui.input(|i| i.pointer.any_released());
        let dragging = self.drag_src.clone();

        egui::ScrollArea::vertical().id_salt("explorer_scroll").auto_shrink([false, false]).show(ui, |ui| {
            let width = ui.available_width();
            for (depth, node) in &rows {
                let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click_and_drag());
                let is_root = *depth == 0;
                let selected = !node.is_dir && self.selected.as_deref() == Some(node.path.as_path());
                let drop_here = dragging.as_deref().is_some_and(|s| !node.path.starts_with(s))
                    && node.is_dir
                    && pointer.is_some_and(|p| rect.contains(p));
                let p = ui.painter();
                if selected {
                    p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), 14.0, c(ColorRole::SecondaryContainer));
                } else if drop_here {
                    p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), 8.0, c(ColorRole::Primary).gamma_multiply(0.25));
                } else if resp.hovered() && dragging.is_none() {
                    p.rect_filled(rect.shrink2(vec2(4.0, 1.0)), 14.0, c(ColorRole::SurfaceContainerHigh));
                }

                let x0 = rect.left() + 10.0 + *depth as f32 * INDENT;
                let cy = rect.center().y;
                let mark = if node.is_dir {
                    self.dir_marks.get(&node.path).copied()
                } else {
                    self.badges.get(&node.path).copied()
                };
                let tint = mark.map(badge_color);
                let open = self.expanded.contains(&node.path);
                if node.is_dir {
                    p.text(
                        egui::pos2(x0 + 7.0, cy),
                        Align2::CENTER_CENTER,
                        material_symbol_text(if open { "expand_more" } else { "chevron_right" }),
                        FontId::proportional(18.0),
                        muted,
                    );
                }
                let icon = if node.is_dir {
                    if open { "folder_open" } else { "folder" }
                } else {
                    file_icon(&node.name)
                };
                p.text(
                    egui::pos2(x0 + 30.0, cy),
                    Align2::CENTER_CENTER,
                    material_symbol_text(icon),
                    FontId::proportional(19.0),
                    on_surface,
                );
                let label_x = x0 + 46.0;
                let clip = Rect::from_min_max(egui::pos2(label_x, rect.top()), egui::pos2(rect.right() - 30.0, rect.bottom()));
                p.with_clip_rect(clip).text(
                    egui::pos2(label_x, cy),
                    Align2::LEFT_CENTER,
                    &node.name,
                    FontId::proportional(14.0),
                    tint.filter(|_| !node.is_dir).unwrap_or(on_surface),
                );
                if let Some(k) = mark {
                    let col = badge_color(k);
                    if node.is_dir {
                        p.circle_filled(egui::pos2(rect.right() - 16.0, cy), 3.5, col);
                    } else {
                        p.text(
                            egui::pos2(rect.right() - 16.0, cy),
                            Align2::CENTER_CENTER,
                            k.letter(),
                            FontId::monospace(12.5),
                            col,
                        );
                    }
                }

                // --- interaction
                if resp.drag_started() && !is_root {
                    drag_started = Some(node.path.clone());
                }
                if drop_here {
                    drop_target = Some(node.path.clone());
                }
                if resp.clicked() && dragging.is_none() {
                    if node.is_dir {
                        toggle = Some(node.path.clone());
                    } else {
                        out.clicked = Some(node.path.clone());
                    }
                }
                if resp.secondary_clicked() {
                    out.context = Some((resp.interact_pointer_pos().unwrap_or(rect.center()), Some(node.path.clone())));
                }
            }
            // Empty space below the rows (right-click for the root menu).
            let rest = ui.available_height();
            if rest > 4.0 {
                let (r, resp) = ui.allocate_exact_size(vec2(width, rest), Sense::click());
                if resp.secondary_clicked() {
                    out.context = Some((resp.interact_pointer_pos().unwrap_or(r.center()), None));
                }
            }
        });

        if let Some(p) = drag_started {
            self.drag_src = Some(p);
        }
        if let Some(p) = toggle {
            let on = !self.expanded.contains(&p);
            self.set_expanded(&p, on);
        }
        if let Some(sel) = &out.clicked {
            self.selected = Some(sel.clone());
        }

        // Floating label while dragging, and the drop itself.
        if let (Some(src), Some(p)) = (&self.drag_src, pointer) {
            let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("explorer_drag"));
            let painter = ui.ctx().layer_painter(layer);
            let galley = painter.layout_no_wrap(name, FontId::proportional(13.0), on_surface);
            let r = Rect::from_min_size(p + vec2(12.0, 8.0), galley.size() + vec2(16.0, 8.0));
            painter.rect_filled(r, 8.0, c(ColorRole::SurfaceContainerHighest));
            painter.galley(r.min + vec2(8.0, 4.0), galley, on_surface);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if released {
            if let (Some(src), Some(dst)) = (self.drag_src.take(), drop_target) {
                out.moved = Some((src, dst));
            }
            self.drag_src = None;
        }
        out
    }
}

fn rank(k: ChangeKind) -> u8 {
    match k {
        ChangeKind::Untracked | ChangeKind::Added => 1,
        ChangeKind::Modified | ChangeKind::Deleted => 2,
        ChangeKind::Conflict => 3,
    }
}

fn badge_color(k: ChangeKind) -> Color32 {
    match k {
        ChangeKind::Untracked | ChangeKind::Added => GREEN,
        ChangeKind::Modified | ChangeKind::Deleted => AMBER,
        ChangeKind::Conflict => RED,
    }
}

/// A cheap hash of the folders the tree shows: a change in any of their
/// modification times means a file was added, removed or renamed.
fn fingerprint(root: &Path, expanded: &HashSet<PathBuf>) -> u64 {
    let mut dirs: Vec<&PathBuf> = expanded.iter().collect();
    dirs.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut one = |p: &Path| {
        p.hash(&mut h);
        match fs::metadata(p).and_then(|m| m.modified()) {
            Ok(t) => t.hash(&mut h),
            Err(_) => 0u8.hash(&mut h),
        }
    };
    one(root);
    for d in dirs {
        one(d);
    }
    h.finish()
}

fn scan_all(root: &Path) -> Scanned {
    let mut budget = MAX_ENTRIES;
    let mut files = Vec::new();
    let nodes = scan(root, 0, &mut budget, &mut files);
    Scanned { nodes, files }
}

fn scan(dir: &Path, depth: usize, budget: &mut usize, files_out: &mut Vec<PathBuf>) -> Vec<Node> {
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
    let key = |a: &(String, PathBuf), b: &(String, PathBuf)| a.0.to_lowercase().cmp(&b.0.to_lowercase());
    dirs.sort_by(key);
    files.sort_by(key);

    let mut out = Vec::with_capacity(dirs.len() + files.len());
    for (name, path) in dirs {
        if *budget == 0 {
            return out;
        }
        *budget -= 1;
        let children = scan(&path, depth + 1, budget, files_out);
        out.push(Node { name, path, is_dir: true, children });
    }
    for (name, path) in files {
        if *budget == 0 {
            return out;
        }
        *budget -= 1;
        files_out.push(path.clone());
        out.push(Node { name, path, is_dir: false, children: Vec::new() });
    }
    out
}

fn file_icon(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "go" | "java" | "kt" | "py" | "js" | "ts" | "tsx" | "jsx" | "cs"
        | "rb" | "php" | "swift" | "lua" | "zig" | "html" | "css" | "scss" => "code",
        "json" | "toml" | "yaml" | "yml" | "xml" | "ini" | "cfg" => "data_object",
        "sh" | "bash" | "zsh" | "bat" | "ps1" => "terminal",
        "md" | "txt" | "rst" => "article",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" => "image",
        "mp3" | "wav" | "ogg" | "flac" | "m4a" | "aac" | "opus" => "audio_file",
        _ => "description",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_changes_when_a_file_appears() {
        let d = std::env::temp_dir().join(format!("kiria-fp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let mut ex = HashSet::new();
        ex.insert(d.clone());
        let before = fingerprint(&d, &ex);
        std::thread::sleep(Duration::from_millis(1100)); // coarse mtimes on some filesystems
        fs::write(d.join("new.txt"), "x").unwrap();
        assert_ne!(before, fingerprint(&d, &ex));
        let s = scan_all(&d);
        assert_eq!(s.files.len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn git_badges_reach_parent_folders() {
        let mut e = Explorer::empty();
        let root = std::env::temp_dir().join(format!("kiria-badge-{}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        e.root = Some(root.clone());
        let canon = fs::canonicalize(&root).unwrap();
        e.set_git(
            Some(&canon),
            &[
                Change { path: "src/a.rs".into(), kind: ChangeKind::Modified, staged: false },
                Change { path: "new.txt".into(), kind: ChangeKind::Untracked, staged: false },
            ],
        );
        assert_eq!(e.badges.get(&root.join("src/a.rs")), Some(&ChangeKind::Modified));
        assert_eq!(e.badges.get(&root.join("new.txt")), Some(&ChangeKind::Untracked));
        assert_eq!(e.dir_marks.get(&root.join("src")), Some(&ChangeKind::Modified));
        // Untracked + modified below the root: the stronger (modified) wins.
        assert_eq!(e.dir_marks.get(&root), Some(&ChangeKind::Modified));
        let _ = fs::remove_dir_all(&root);
    }
}
