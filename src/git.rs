//! Real Git support: a thin wrapper around the `git` command line tool.
//!
//! Nothing here touches the UI. Every function blocks, so the app runs them on
//! a worker thread (see `GitState` in `gitview.rs`). `GIT_TERMINAL_PROMPT=0`
//! plus a timeout make sure a missing credential can never hang the editor.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Untracked,
    Conflict,
}

impl ChangeKind {
    pub fn letter(self) -> &'static str {
        match self {
            ChangeKind::Modified => "M",
            ChangeKind::Added => "A",
            ChangeKind::Deleted => "D",
            ChangeKind::Untracked => "U",
            ChangeKind::Conflict => "!",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Path relative to the repository root, always with `/` separators.
    pub path: String,
    pub kind: ChangeKind,
    /// This entry is about what is in the index (staged), not the work tree.
    pub staged: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub subject: String,
    pub author: String,
    pub when: String,
    /// Reachable from a remote branch. `false` means the commit exists only here.
    pub pushed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// `git` could not be started at all.
    pub git_missing: bool,
    /// The folder is not inside a repository.
    pub root: Option<PathBuf>,
    pub branch: String,
    pub has_commits: bool,
    pub has_remote: bool,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub changes: Vec<Change>,
    pub branches: Vec<String>,
    pub commits: Vec<Commit>,
    /// What each open file looked like at HEAD (the base for the gutter markers).
    /// `Some("")` for brand-new files, `None` when git has no opinion.
    pub baselines: HashMap<PathBuf, Option<String>>,
}

// ------------------------------------------------------------------ plumbing

fn command(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

#[derive(Debug)]
pub enum RunError {
    /// The `git` executable is not available.
    Missing,
    Failed(String),
}

impl RunError {
    pub fn message(&self) -> String {
        match self {
            RunError::Missing => "Git is not installed (or not on PATH)".into(),
            RunError::Failed(m) => m.clone(),
        }
    }
}

fn run_with(dir: &Path, args: &[&str], timeout: Duration) -> Result<String, RunError> {
    let mut child = command(dir).args(args).spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            RunError::Missing
        } else {
            RunError::Failed(e.to_string())
        }
    })?;
    // Drain both pipes on their own threads so a big `status` can't deadlock.
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(o) = out.as_mut() {
            let _ = o.read_to_end(&mut v);
        }
        v
    });
    let t_err = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(e) = err.as_mut() {
            let _ = e.read_to_end(&mut v);
        }
        v
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(RunError::Failed(format!(
                        "git {} timed out after {}s",
                        args.first().copied().unwrap_or(""),
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => break Err(RunError::Failed(e.to_string())),
        }
    }?;
    let stdout = String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
    if status.success() {
        Ok(stdout)
    } else {
        let msg = if stderr.trim().is_empty() { stdout } else { stderr };
        Err(RunError::Failed(first_lines(&msg, 2)))
    }
}

fn run(dir: &Path, args: &[&str]) -> Result<String, RunError> {
    run_with(dir, args, Duration::from_secs(20))
}

fn run_net(dir: &Path, args: &[&str]) -> Result<String, RunError> {
    run_with(dir, args, Duration::from_secs(90))
}

fn first_lines(s: &str, n: usize) -> String {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(n)
        .collect::<Vec<_>>()
        .join(" · ")
}

fn ok(dir: &Path, args: &[&str]) -> bool {
    run(dir, args).is_ok()
}

// ----------------------------------------------------------------- snapshot

pub fn repo_root(dir: &Path) -> Result<Option<PathBuf>, RunError> {
    match run(dir, &["rev-parse", "--show-toplevel"]) {
        Ok(s) => {
            let t = s.trim();
            Ok((!t.is_empty()).then(|| PathBuf::from(t)))
        }
        Err(RunError::Missing) => Err(RunError::Missing),
        Err(_) => Ok(None),
    }
}

fn kind_of(k: char) -> ChangeKind {
    match k {
        'A' | 'C' => ChangeKind::Added,
        'D' => ChangeKind::Deleted,
        _ => ChangeKind::Modified,
    }
}

/// One entry per (file, side): a file can be both staged and modified again.
fn parse_status(raw: &str) -> Vec<Change> {
    let mut out = Vec::new();
    for entry in raw.split('\0') {
        if entry.len() < 4 {
            continue;
        }
        let b = entry.as_bytes();
        let (x, y) = (b[0] as char, b[1] as char);
        let path = entry[3..].to_string();
        if x == '?' && y == '?' {
            out.push(Change { path, kind: ChangeKind::Untracked, staged: false });
        } else if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
            out.push(Change { path, kind: ChangeKind::Conflict, staged: false });
        } else if x == 'A' && y == 'D' {
            // added, then deleted in the work tree: nothing left
        } else {
            if x != ' ' {
                out.push(Change { path: path.clone(), kind: kind_of(x), staged: true });
            }
            if y != ' ' {
                out.push(Change { path, kind: kind_of(y), staged: false });
            }
        }
    }
    out.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
    out
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Reads everything the Source Control tab shows, plus the HEAD text of `docs`.
pub fn snapshot(dir: &Path, docs: &[PathBuf], history: usize) -> Snapshot {
    let mut s = Snapshot::default();
    let top = match repo_root(dir) {
        Ok(Some(t)) => t,
        Ok(None) => return s,
        Err(_) => {
            s.git_missing = true;
            return s;
        }
    };
    s.root = Some(top.clone());
    s.has_commits = ok(&top, &["rev-parse", "--verify", "-q", "HEAD"]);
    s.branch = run(&top, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty())
        .or_else(|| {
            run(&top, &["rev-parse", "--short", "HEAD"])
                .ok()
                .map(|h| format!("detached @ {}", h.trim()))
        })
        .unwrap_or_else(|| "main".into());
    s.has_remote = run(&top, &["remote"]).is_ok_and(|r| !r.trim().is_empty());
    s.upstream = run(&top, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
        .ok()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty());
    if s.upstream.is_some() {
        if let Ok(c) = run(&top, &["rev-list", "--left-right", "--count", "@{u}...HEAD"]) {
            let mut it = c.split_whitespace().map(|n| n.parse::<usize>().unwrap_or(0));
            s.behind = it.next().unwrap_or(0);
            s.ahead = it.next().unwrap_or(0);
        }
    }
    if let Ok(b) = run(&top, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]) {
        s.branches = b.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    }
    if let Ok(st) = run(&top, &["status", "--porcelain=v1", "-z", "-uall", "--no-renames"]) {
        s.changes = parse_status(&st);
    }

    if s.has_commits {
        let n = history.max(1).to_string();
        // Commits that no remote branch contains exist only on this machine.
        let local: HashSet<String> = run(&top, &["rev-list", "-n", &n, "HEAD", "--not", "--remotes"])
            .map(|o| o.lines().map(|l| l.trim().to_string()).collect())
            .unwrap_or_default();
        if let Ok(log) = run(
            &top,
            &["log", "-n", &n, "--pretty=format:%H%x1f%h%x1f%s%x1f%an%x1f%ar%x1e"],
        ) {
            for rec in log.split('\u{1e}') {
                let f: Vec<&str> = rec.trim_start_matches('\n').split('\u{1f}').collect();
                if f.len() < 5 {
                    continue;
                }
                s.commits.push(Commit {
                    pushed: !local.contains(f[0]),
                    hash: f[0].to_string(),
                    short: f[1].to_string(),
                    subject: f[2].to_string(),
                    author: f[3].to_string(),
                    when: f[4].to_string(),
                });
            }
        }
    }

    // Baselines for the gutter markers of open files.
    let top_c = canon(&top);
    for p in docs {
        let Ok(rel) = canon(p).strip_prefix(&top_c).map(|r| r.to_path_buf()) else {
            continue;
        };
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        if s.changes.iter().any(|c| c.path == rel_s && c.kind == ChangeKind::Untracked) {
            s.baselines.insert(p.clone(), Some(String::new()));
            continue;
        }
        if !s.has_commits {
            continue;
        }
        let spec = format!("HEAD:{rel_s}");
        let base = run(&top, &["show", &spec]).ok().map(|t| t.replace("\r\n", "\n"));
        s.baselines.insert(p.clone(), base);
    }
    s
}

// --------------------------------------------------------------- operations

fn no_repo() -> String {
    "This folder is not a Git repository".into()
}

fn map(r: Result<String, RunError>) -> Result<String, String> {
    r.map_err(|e| e.message())
}

pub fn init(dir: &Path) -> Result<String, String> {
    map(run(dir, &["init"])).map(|_| "Initialized an empty Git repository".into())
}

pub fn discard_file(top: &Path, change: &Change, has_commits: bool) -> Result<String, String> {
    let rel = change.path.as_str();
    match change.kind {
        ChangeKind::Untracked => {
            let p = top.join(rel);
            std::fs::remove_file(&p).map_err(|e| format!("Could not delete {rel}: {e}"))?;
        }
        ChangeKind::Added => {
            map(run(top, &["rm", "-f", "-q", "--", rel]))?;
        }
        _ => {
            if !has_commits {
                return Err(no_repo());
            }
            map(run(top, &["restore", "--source=HEAD", "--staged", "--worktree", "--", rel]))?;
        }
    }
    Ok(format!("Discarded changes in {rel}"))
}

pub fn discard_all(top: &Path, has_commits: bool) -> Result<String, String> {
    if has_commits {
        map(run(top, &["reset", "--hard", "-q", "HEAD"]))?;
    } else {
        let _ = run(top, &["rm", "-r", "-f", "--cached", "-q", "."]);
    }
    map(run(top, &["clean", "-fdq"]))?;
    Ok("Discarded all changes".into())
}

pub fn commit(top: &Path, message: &str) -> Result<String, String> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err("A commit needs a message".into());
    }
    // Commit what is staged; with nothing staged, commit everything.
    let staged = run(top, &["diff", "--cached", "--name-only"]).is_ok_and(|o| !o.trim().is_empty());
    if !staged {
        map(run(top, &["add", "-A"]))?;
    }
    map(run(top, &["commit", "-m", msg]))?;
    Ok("Committed".into())
}

pub fn stage(top: &Path, rel: &str) -> Result<String, String> {
    map(run(top, &["add", "-A", "--", rel])).map(|_| format!("Staged {rel}"))
}

pub fn unstage(top: &Path, rel: &str, has_commits: bool) -> Result<String, String> {
    if has_commits {
        map(run(top, &["restore", "--staged", "--", rel]))?;
    } else {
        map(run(top, &["rm", "--cached", "-q", "--", rel]))?;
    }
    Ok(format!("Unstaged {rel}"))
}

pub fn stage_all(top: &Path) -> Result<String, String> {
    map(run(top, &["add", "-A"])).map(|_| "Staged all changes".into())
}

pub fn unstage_all(top: &Path, has_commits: bool) -> Result<String, String> {
    if has_commits {
        map(run(top, &["reset", "-q"]))?;
    } else {
        let _ = run(top, &["rm", "-r", "--cached", "-q", "."]);
    }
    Ok("Unstaged all changes".into())
}

pub fn checkout(top: &Path, branch: &str) -> Result<String, String> {
    map(run(top, &["checkout", branch])).map(|_| format!("Switched to {branch}"))
}

pub fn create_branch(top: &Path, name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() || n.contains(char::is_whitespace) {
        return Err("Branch names cannot be empty or contain spaces".into());
    }
    map(run(top, &["checkout", "-b", n])).map(|_| format!("Created and switched to {n}"))
}

/// The diff of one file against HEAD (staged and unstaged together).
pub fn diff_file(top: &Path, change: &Change, has_commits: bool) -> Result<String, String> {
    let rel = change.path.as_str();
    if change.kind == ChangeKind::Untracked || !has_commits {
        // Everything is new: show the whole file as added.
        let text = std::fs::read_to_string(top.join(rel)).map_err(|e| e.to_string())?;
        let n = text.lines().count();
        let mut d = format!("diff --git a/{rel} b/{rel}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel}\n@@ -0,0 +1,{n} @@\n");
        for l in text.lines() {
            d.push('+');
            d.push_str(l);
            d.push('\n');
        }
        return Ok(d);
    }
    map(run(top, &["diff", "HEAD", "--no-color", "--no-ext-diff", "-U3", "--", rel]))
}

/// A commit: message, then its patch.
pub fn show_commit(top: &Path, hash: &str) -> Result<String, String> {
    map(run(top, &["show", "--no-color", "--no-ext-diff", "--format=%an <%ae>%n%ar%n%n%B%n", "-U3", hash]))
}

/// Undoes one hunk in the work tree (`patch` is a file header plus the hunk).
pub fn revert_hunk(top: &Path, patch: &str) -> Result<String, String> {
    let mut child = command(top)
        .args(["apply", "-R", "--recount", "--whitespace=nowarn", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    {
        use std::io::Write;
        if let Some(mut i) = child.stdin.take() {
            let _ = i.write_all(patch.as_bytes());
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok("Reverted the change".into())
    } else {
        Err(first_lines(&String::from_utf8_lossy(&out.stderr), 2))
    }
}

pub fn push(top: &Path) -> Result<String, String> {
    let has_up = ok(top, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]);
    if has_up {
        return map(run_net(top, &["push"])).map(|_| "Pushed".into());
    }
    let remotes = map(run(top, &["remote"]))?;
    let names: Vec<&str> = remotes.lines().map(str::trim).filter(|r| !r.is_empty()).collect();
    let Some(remote) = names.iter().find(|r| **r == "origin").or(names.first()) else {
        return Err("No remote configured. Add one with: git remote add origin <url>".into());
    };
    map(run_net(top, &["push", "-u", remote, "HEAD"])).map(|_| format!("Pushed to {remote}"))
}

pub fn pull(top: &Path) -> Result<String, String> {
    map(run_net(top, &["pull", "--ff-only"])).map(|o| {
        if o.contains("Already up to date") {
            "Already up to date".into()
        } else {
            "Pulled".into()
        }
    })
}

pub fn fetch(top: &Path) -> Result<String, String> {
    map(run_net(top, &["fetch", "--all", "--prune"])).map(|_| "Fetched".into())
}

/// Undoes the latest commit but keeps its changes.
pub fn undo_last_commit(top: &Path) -> Result<String, String> {
    map(run(top, &["reset", "--soft", "HEAD~1"])).map(|_| "Undid the last commit (changes kept)".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kiria-git-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn g(d: &Path, a: &[&str]) {
        run(d, a).unwrap();
    }

    fn setup(name: &str) -> PathBuf {
        let d = tmp(name);
        g(&d, &["init", "-q", "-b", "main"]);
        g(&d, &["config", "user.email", "t@t"]);
        g(&d, &["config", "user.name", "T"]);
        g(&d, &["config", "commit.gpgsign", "false"]);
        d
    }

    #[test]
    fn status_commit_discard_cycle() {
        let d = setup("cycle");
        fs::write(d.join("a.txt"), "one\n").unwrap();
        fs::write(d.join("b.txt"), "bee\n").unwrap();
        assert!(commit(&d, "   ").is_err(), "empty message must be refused");
        commit(&d, "first").unwrap();

        fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
        fs::write(d.join("c.txt"), "new\n").unwrap();
        fs::remove_file(d.join("b.txt")).unwrap();
        let s = snapshot(&d, &[d.join("a.txt"), d.join("c.txt")], 10);
        assert_eq!(s.branch, "main");
        let kinds: Vec<_> = s.changes.iter().map(|c| (c.path.as_str(), c.kind)).collect();
        assert_eq!(
            kinds,
            vec![
                ("a.txt", ChangeKind::Modified),
                ("b.txt", ChangeKind::Deleted),
                ("c.txt", ChangeKind::Untracked)
            ]
        );
        assert_eq!(s.baselines[&d.join("a.txt")].as_deref(), Some("one\n"));
        assert_eq!(s.baselines[&d.join("c.txt")].as_deref(), Some(""));

        // Single-file discard.
        let ch = s.changes[0].clone();
        discard_file(&d, &ch, true).unwrap();
        assert_eq!(fs::read_to_string(d.join("a.txt")).unwrap(), "one\n");
        let c = Change { path: "c.txt".into(), kind: ChangeKind::Untracked, staged: false };
        discard_file(&d, &c, true).unwrap();
        assert!(!d.join("c.txt").exists());
        assert!(d.join("a.txt").exists());

        // Discard everything restores the deleted file too.
        fs::write(d.join("a.txt"), "x\n").unwrap();
        fs::write(d.join("z.txt"), "z\n").unwrap();
        discard_all(&d, true).unwrap();
        assert!(snapshot(&d, &[], 10).changes.is_empty());
        assert!(d.join("b.txt").exists());
        assert!(!d.join("z.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn commits_are_local_until_pushed() {
        let remote = tmp("remote");
        g(&remote, &["init", "-q", "--bare", "-b", "main"]);
        let d = setup("local");
        g(&d, &["remote", "add", "origin", remote.to_str().unwrap()]);
        fs::write(d.join("f"), "1\n").unwrap();
        commit(&d, "one").unwrap();
        let s = snapshot(&d, &[], 10);
        assert!(s.has_remote && s.upstream.is_none());
        assert_eq!(s.commits.len(), 1);
        assert!(!s.commits[0].pushed, "never pushed -> local only");

        push(&d).unwrap(); // sets the upstream
        fs::write(d.join("f"), "2\n").unwrap();
        commit(&d, "two").unwrap();
        let s = snapshot(&d, &[], 10);
        assert_eq!(s.upstream.as_deref(), Some("origin/main"));
        assert_eq!(s.ahead, 1);
        assert_eq!(s.commits.len(), 2);
        assert!(!s.commits[0].pushed && s.commits[0].subject == "two");
        assert!(s.commits[1].pushed && s.commits[1].subject == "one");

        push(&d).unwrap();
        assert!(snapshot(&d, &[], 10).commits.iter().all(|c| c.pushed));
        undo_last_commit(&d).unwrap();
        assert_eq!(snapshot(&d, &[], 10).changes.len(), 1);
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&remote);
    }

    #[test]
    fn staging_branches_diffs_and_hunk_revert() {
        let d = setup("stage");
        fs::write(d.join("a.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n").unwrap();
        fs::write(d.join("b.txt"), "b\n").unwrap();
        commit(&d, "base").unwrap();

        fs::write(d.join("a.txt"), "ONE\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\nTWELVE\n").unwrap();
        fs::write(d.join("b.txt"), "bee\n").unwrap();
        stage(&d, "b.txt").unwrap();
        let s = snapshot(&d, &[], 10);
        assert!(s.changes.iter().any(|c| c.path == "b.txt" && c.staged));
        assert!(s.changes.iter().any(|c| c.path == "a.txt" && !c.staged));
        // With something staged, only that is committed.
        commit(&d, "only b").unwrap();
        let s = snapshot(&d, &[], 10);
        assert_eq!(s.changes.len(), 1);
        assert_eq!(s.changes[0].path, "a.txt");
        unstage_all(&d, true).unwrap();

        // Diff of a modified file has two hunks; revert the first one only.
        let ch = s.changes[0].clone();
        let diff = diff_file(&d, &ch, true).unwrap();
        assert_eq!(diff.matches("\n@@ ").count(), 2, "{diff}");
        let head_end = diff.find("\n@@ ").unwrap() + 1;
        let header = &diff[..head_end];
        let first_hunk_end = diff[head_end..].find("\n@@ ").map(|i| head_end + i + 1).unwrap();
        let patch = format!("{header}{}", &diff[head_end..first_hunk_end]);
        revert_hunk(&d, &patch).unwrap();
        let now = fs::read_to_string(d.join("a.txt")).unwrap();
        assert!(now.starts_with("1\n"), "first hunk reverted: {now}");
        assert!(now.ends_with("TWELVE\n"), "second hunk kept: {now}");

        // Branches.
        create_branch(&d, "feature").unwrap();
        assert!(create_branch(&d, "bad name").is_err());
        let s = snapshot(&d, &[], 10);
        assert_eq!(s.branch, "feature");
        assert!(s.branches.contains(&"main".to_string()) && s.branches.contains(&"feature".to_string()));
        commit(&d, "on feature").unwrap();
        checkout(&d, "main").unwrap();
        assert_eq!(snapshot(&d, &[], 10).branch, "main");
        let head = snapshot(&d, &[], 10).commits[0].hash.clone();
        let shown = show_commit(&d, &head).unwrap();
        assert!(shown.contains("only b") && shown.contains("diff --git"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn not_a_repo_and_unborn_repo() {
        let d = tmp("plain");
        assert!(snapshot(&d, &[], 10).root.is_none());
        let d2 = setup("unborn");
        fs::write(d2.join("n.txt"), "n\n").unwrap();
        let s = snapshot(&d2, &[d2.join("n.txt")], 10);
        assert!(!s.has_commits);
        assert_eq!(s.changes.len(), 1);
        discard_all(&d2, false).unwrap();
        assert!(!d2.join("n.txt").exists());
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&d2);
    }
}
