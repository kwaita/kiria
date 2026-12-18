//! F5: work out how to run the current file or project.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Type this into a terminal, started in `cwd`.
    Shell { command: String, cwd: PathBuf, label: String },
    /// Show the file in the default web browser.
    Browser(PathBuf),
}

fn q(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.contains(' ') || s.contains('(') || s.contains(')') {
        format!("\"{s}\"")
    } else {
        s.into_owned()
    }
}

/// The nearest folder (starting at the file's own) holding any of `names`.
fn find_up(start: &Path, names: &[&str], stop: Option<&Path>) -> Option<PathBuf> {
    let mut dir = if start.is_dir() { Some(start) } else { start.parent() };
    while let Some(d) = dir {
        if names.iter().any(|n| d.join(n).exists()) {
            return Some(d.to_path_buf());
        }
        if Some(d) == stop {
            break;
        }
        dir = d.parent();
    }
    None
}

fn npm_script(dir: &Path) -> Option<&'static str> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let scripts = v.get("scripts")?.as_object()?;
    ["dev", "start", "serve"].into_iter().find(|s| scripts.contains_key(*s))
}

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

fn project_plan(root: &Path) -> Option<Plan> {
    let shell = |command: &str, label: &str| Plan::Shell { command: command.into(), cwd: root.to_path_buf(), label: label.into() };
    if let Some(s) = npm_script(root) {
        return Some(shell(&if s == "start" { "npm start".to_string() } else { format!("npm run {s}") }, "npm"));
    }
    if root.join("Cargo.toml").exists() {
        return Some(shell("cargo run", "cargo"));
    }
    if root.join("go.mod").exists() {
        return Some(shell("go run .", "go"));
    }
    if root.join("manage.py").exists() {
        return Some(shell(&format!("{} manage.py runserver", python()), "django"));
    }
    if root.join("pom.xml").exists() {
        return Some(shell("mvn -q compile exec:java", "maven"));
    }
    if root.join("build.gradle").exists() || root.join("build.gradle.kts").exists() {
        return Some(shell("gradle run", "gradle"));
    }
    if root.join("Package.swift").exists() {
        return Some(shell("swift run", "swift"));
    }
    if root.join("pubspec.yaml").exists() {
        return Some(shell("flutter run", "flutter"));
    }
    for main in ["main.py", "app.py", "run.py", "__main__.py"] {
        if root.join(main).exists() {
            return Some(shell(&format!("{} {main}", python()), "python"));
        }
    }
    if root.join("index.js").exists() {
        return Some(shell("node index.js", "node"));
    }
    if root.join("Makefile").exists() {
        return Some(shell("make run", "make"));
    }
    if root.join("index.html").exists() {
        return Some(Plan::Browser(root.join("index.html")));
    }
    None
}

/// Decides what F5 does for `file` (the active document) inside `root` (the open folder).
pub fn detect(root: Option<&Path>, file: Option<&Path>) -> Option<Plan> {
    if let Some(f) = file {
        let ext = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let dir = f.parent().unwrap_or(Path::new(".")).to_path_buf();
        let here = |command: String, label: &str| Plan::Shell { command, cwd: dir.clone(), label: label.into() };
        let name = q(f.file_name().map(Path::new).unwrap_or(f));
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        match ext.as_str() {
            "html" | "htm" => return Some(Plan::Browser(f.to_path_buf())),
            "py" => return Some(here(format!("{} {name}", python()), "python")),
            "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" => {
                // A package with a start / dev script wins over a lone file.
                if let Some(pkg) = find_up(f, &["package.json"], root) {
                    if let Some(s) = npm_script(&pkg) {
                        let command = if s == "start" { "npm start".to_string() } else { format!("npm run {s}") };
                        return Some(Plan::Shell { command, cwd: pkg, label: "npm".into() });
                    }
                }
                let cmd = if ext.starts_with('t') { format!("npx tsx {name}") } else { format!("node {name}") };
                return Some(here(cmd, "node"));
            }
            "rs" => {
                if let Some(c) = find_up(f, &["Cargo.toml"], root) {
                    return Some(Plan::Shell { command: "cargo run".into(), cwd: c, label: "cargo".into() });
                }
                let exe = if cfg!(windows) { format!("{stem}.exe") } else { format!("./{stem}") };
                return Some(here(format!("rustc {name} && {exe}"), "rustc"));
            }
            "go" => {
                if let Some(m) = find_up(f, &["go.mod"], root) {
                    return Some(Plan::Shell { command: "go run .".into(), cwd: m, label: "go".into() });
                }
                return Some(here(format!("go run {name}"), "go"));
            }
            "java" => return Some(here(format!("java {name}"), "java")),
            "c" => {
                let exe = if cfg!(windows) { format!("{stem}.exe") } else { format!("./{stem}") };
                return Some(here(format!("cc {name} -o {stem} && {exe}"), "cc"));
            }
            "cpp" | "cc" | "cxx" => {
                let exe = if cfg!(windows) { format!("{stem}.exe") } else { format!("./{stem}") };
                return Some(here(format!("c++ {name} -o {stem} && {exe}"), "c++"));
            }
            "sh" | "bash" => return Some(here(format!("bash {name}"), "bash")),
            "zsh" => return Some(here(format!("zsh {name}"), "zsh")),
            "ps1" => return Some(here(format!("powershell -ExecutionPolicy Bypass -File {name}"), "powershell")),
            "bat" | "cmd" => return Some(here(name, "batch")),
            "rb" => return Some(here(format!("ruby {name}"), "ruby")),
            "php" => return Some(here(format!("php {name}"), "php")),
            "lua" => return Some(here(format!("lua {name}"), "lua")),
            "swift" => return Some(here(format!("swift {name}"), "swift")),
            "pl" => return Some(here(format!("perl {name}"), "perl")),
            "r" => return Some(here(format!("Rscript {name}"), "R")),
            "jl" => return Some(here(format!("julia {name}"), "julia")),
            "dart" => return Some(here(format!("dart run {name}"), "dart")),
            "kts" => return Some(here(format!("kotlin {name}"), "kotlin")),
            _ => {}
        }
        // A file we cannot run itself (README, config...): fall through to the project.
        if let Some(p) = find_up(f, &["package.json", "Cargo.toml", "go.mod", "manage.py", "pom.xml", "Makefile", "pubspec.yaml"], root)
            .and_then(|d| project_plan(&d))
        {
            return Some(p);
        }
    }
    root.and_then(project_plan)
}

/// Opens `path` in the default browser.
pub fn open_in_browser(path: &Path) -> Result<(), String> {
    let p = path.to_string_lossy().into_owned();
    let result = if cfg!(target_os = "windows") {
        std::process::Command::new("cmd").args(["/C", "start", "", &p]).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(&p).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(&p).spawn()
    };
    result.map(|_| ()).map_err(|e| format!("Could not open the browser: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kiria-run-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn cmd(p: Option<Plan>) -> String {
        match p {
            Some(Plan::Shell { command, .. }) => command,
            other => panic!("expected a shell plan, got {other:?}"),
        }
    }

    #[test]
    fn single_files_run_by_extension() {
        let d = tmp("files");
        let py = d.join("my script.py");
        assert!(cmd(detect(Some(&d), Some(&py))).ends_with("\"my script.py\""));
        assert!(cmd(detect(Some(&d), Some(&d.join("a.go")))).starts_with("go run"));
        assert_eq!(detect(Some(&d), Some(&d.join("page.html"))), Some(Plan::Browser(d.join("page.html"))));
        assert!(cmd(detect(Some(&d), Some(&d.join("x.rs")))).starts_with("rustc x.rs"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn projects_use_their_own_tooling() {
        let d = tmp("proj");
        fs::create_dir_all(d.join("src")).unwrap();
        fs::write(d.join("Cargo.toml"), "[package]").unwrap();
        // A Rust file inside a cargo project runs the project.
        assert_eq!(cmd(detect(Some(&d), Some(&d.join("src/main.rs")))), "cargo run");
        // A README falls back to the project too.
        assert_eq!(cmd(detect(Some(&d), Some(&d.join("README.md")))), "cargo run");
        // No file open: the folder decides.
        assert_eq!(cmd(detect(Some(&d), None)), "cargo run");

        let n = tmp("node");
        fs::write(n.join("package.json"), r#"{"scripts":{"build":"x","dev":"vite"}}"#).unwrap();
        fs::write(n.join("main.js"), "").unwrap();
        assert_eq!(cmd(detect(Some(&n), Some(&n.join("main.js")))), "npm run dev");
        let plain = tmp("plainjs");
        assert!(cmd(detect(Some(&plain), Some(&plain.join("a.js")))).starts_with("node a.js"));

        let py = tmp("django");
        fs::write(py.join("manage.py"), "").unwrap();
        assert!(cmd(detect(Some(&py), None)).contains("manage.py runserver"));
        let empty = tmp("empty");
        assert_eq!(detect(Some(&empty), None), None);
        for x in [d, n, plain, py, empty] {
            let _ = fs::remove_dir_all(x);
        }
    }
}
