//! F5: work out how to run the current file or project.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    /// Type this into a terminal, started in `cwd`.
    Shell { command: String, cwd: PathBuf, label: String },
    /// Show the file in the default web browser.
    Browser(PathBuf),
    /// Running would not be safe; say why.
    Refused(String),
}

/// The kind of shell the command will be typed into.
#[derive(Clone, Copy, PartialEq, Debug)]
#[allow(clippy::enum_variant_names)] // "PowerShell" is the product name
pub enum Shell {
    Posix,
    Fish,
    PowerShell,
    Cmd,
    /// Unknown quoting rules: only plain names are accepted.
    Other,
}

impl Shell {
    pub fn from_program(program: &str) -> Self {
        let name = program.rsplit(['/', '\\']).next().unwrap_or(program).to_lowercase();
        match name.trim_end_matches(".exe") {
            "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" | "mksh" => Shell::Posix,
            "fish" => Shell::Fish,
            "pwsh" | "powershell" => Shell::PowerShell,
            "cmd" => Shell::Cmd,
            _ => Shell::Other,
        }
    }

    /// `s` as one literal argument, or `None` if it cannot be passed safely.
    fn quote(self, s: &str) -> Option<String> {
        // Control characters act on the terminal itself, quoted or not.
        if s.chars().any(char::is_control) {
            return None;
        }
        // A name starting with `-` would be read as an option.
        let s = if s.starts_with('-') { format!("./{s}") } else { s.to_owned() };
        let plain = |c: char| {
            c.is_alphanumeric() || "._-/+".contains(c) || (cfg!(windows) && "\\:".contains(c))
        };
        if !s.is_empty() && s.chars().all(plain) {
            return Some(s);
        }
        match self {
            Shell::Posix => Some(format!("'{}'", s.replace('\'', r"'\''"))),
            Shell::Fish => Some(format!("'{}'", s.replace('\\', r"\\").replace('\'', r"\'"))),
            Shell::PowerShell => {
                let mut out = String::from("'");
                for c in s.chars() {
                    // PowerShell treats curly single quotes as quotes too.
                    if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
                        out.push(c);
                    }
                    out.push(c);
                }
                out.push('\'');
                Some(out)
            }
            // cmd expands %VAR% even inside quotes.
            Shell::Cmd if !s.contains(['%', '"']) => Some(format!("\"{s}\"")),
            Shell::Cmd | Shell::Other => None,
        }
    }

    /// Runs the program `name` found in the working directory.
    fn invoke_local(self, name: &str) -> Option<String> {
        let path = if cfg!(windows) { format!(".\\{name}") } else { format!("./{name}") };
        let quoted = self.quote(&path)?;
        // PowerShell needs `&` to run a quoted string.
        Some(if self == Shell::PowerShell && quoted.starts_with('\'') {
            format!("& {quoted}")
        } else {
            quoted
        })
    }

    /// `second` only if `first` succeeded.
    fn then(self, first: String, second: String) -> String {
        match self {
            // Windows PowerShell 5 has no `&&`.
            Shell::PowerShell => format!("{first}; if ($?) {{ {second} }}"),
            Shell::Fish => format!("{first}; and {second}"),
            _ => format!("{first} && {second}"),
        }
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
pub fn detect(root: Option<&Path>, file: Option<&Path>, sh: Shell) -> Option<Plan> {
    if let Some(f) = file {
        let ext = f.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let dir = f.parent().unwrap_or(Path::new(".")).to_path_buf();
        let here = |command: String, label: &str| Plan::Shell { command, cwd: dir.clone(), label: label.into() };
        let raw = f.file_name().unwrap_or(f.as_os_str()).to_string_lossy().into_owned();
        let quoted = sh.quote(&raw);
        let name = quoted.clone().unwrap_or_default();
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let binary = if cfg!(windows) { format!("{stem}.exe") } else { stem };
        // Compile to `binary`, then run it.
        let build = |compiler: &str, flag: bool| {
            let out = sh.quote(&binary)?;
            let compile = if flag {
                format!("{compiler} {name} -o {out}")
            } else {
                format!("{compiler} {name}")
            };
            Some(sh.then(compile, sh.invoke_local(&binary)?))
        };
        let refused = || Plan::Refused(format!("Not run: the file name “{raw}” is unsafe to type into this shell. Rename it first."));
        let uses_name = matches!(
            ext.as_str(),
            "py" | "go" | "java" | "sh" | "bash" | "zsh" | "ps1" | "rb" | "php" | "lua" | "swift"
                | "pl" | "r" | "jl" | "dart" | "kts" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx"
        );
        // Project-level commands below never mention the file, so they are fine.
        let runs_project = match ext.as_str() {
            "go" => find_up(f, &["go.mod"], root).is_some(),
            "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" => {
                find_up(f, &["package.json"], root).is_some_and(|d| npm_script(&d).is_some())
            }
            _ => false,
        };
        if uses_name && !runs_project && quoted.is_none() {
            return Some(refused());
        }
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
                return Some(match build("rustc", false) {
                    Some(c) if quoted.is_some() => here(c, "rustc"),
                    _ => refused(),
                });
            }
            "go" => {
                if let Some(m) = find_up(f, &["go.mod"], root) {
                    return Some(Plan::Shell { command: "go run .".into(), cwd: m, label: "go".into() });
                }
                return Some(here(format!("go run {name}"), "go"));
            }
            "java" => return Some(here(format!("java {name}"), "java")),
            "c" | "cpp" | "cc" | "cxx" => {
                let (compiler, label) = if ext == "c" { ("cc", "cc") } else { ("c++", "c++") };
                return Some(match build(compiler, true) {
                    Some(c) if quoted.is_some() => here(c, label),
                    _ => refused(),
                });
            }
            "sh" | "bash" => return Some(here(format!("bash {name}"), "bash")),
            "zsh" => return Some(here(format!("zsh {name}"), "zsh")),
            "ps1" => return Some(here(format!("powershell -ExecutionPolicy Bypass -File {name}"), "powershell")),
            "bat" | "cmd" => {
                return Some(sh.invoke_local(&raw).map_or_else(refused, |c| here(c, "batch")));
            }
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
        // Not `cmd /C start`: cmd would interpret `&` and friends in the name.
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &p]).spawn()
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
        assert!(cmd(detect(Some(&d), Some(&py), Shell::Posix)).ends_with("'my script.py'"));
        assert!(cmd(detect(Some(&d), Some(&d.join("a.go")), Shell::Posix)).starts_with("go run"));
        assert_eq!(detect(Some(&d), Some(&d.join("page.html")), Shell::Posix), Some(Plan::Browser(d.join("page.html"))));
        assert!(cmd(detect(Some(&d), Some(&d.join("x.rs")), Shell::Posix)).starts_with("rustc x.rs"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn hostile_names_stay_one_argument() {
        let names = ["a;echo INJECTED", "a&b", "$(echo INJECTED)", "`id`", "it's", "a b\"c", "-rf", "x|y>z"];
        for name in names {
            let quoted = Shell::Posix.quote(name).unwrap();
            let out = std::process::Command::new("sh").arg("-c").arg(format!("printf %s {quoted}")).output();
            if let Ok(out) = out {
                let got = String::from_utf8_lossy(&out.stdout);
                assert_eq!(got.strip_prefix("./").unwrap_or(&got), name);
            }
        }
        assert_eq!(Shell::PowerShell.quote("a'b\u{2019};c").unwrap(), "'a''b\u{2019}\u{2019};c'");
        assert_eq!(Shell::Cmd.quote("a&b.py").unwrap(), "\"a&b.py\"");
        assert_eq!(Shell::Cmd.quote("%PATH%.py"), None);
        assert_eq!(Shell::Other.quote("a;b"), None);
        assert_eq!(Shell::Posix.quote("a\nb"), None);
        let d = tmp("hostile");
        let plan = detect(Some(&d), Some(&d.join("a\nb.py")), Shell::Posix);
        assert!(matches!(plan, Some(Plan::Refused(_))));
        let c = cmd(detect(Some(&d), Some(&d.join("x;y.c")), Shell::Posix));
        assert_eq!(c, "cc 'x;y.c' -o 'x;y' && './x;y'");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn projects_use_their_own_tooling() {
        let d = tmp("proj");
        fs::create_dir_all(d.join("src")).unwrap();
        fs::write(d.join("Cargo.toml"), "[package]").unwrap();
        // A Rust file inside a cargo project runs the project.
        assert_eq!(cmd(detect(Some(&d), Some(&d.join("src/main.rs")), Shell::Posix)), "cargo run");
        // A README falls back to the project too.
        assert_eq!(cmd(detect(Some(&d), Some(&d.join("README.md")), Shell::Posix)), "cargo run");
        // No file open: the folder decides.
        assert_eq!(cmd(detect(Some(&d), None, Shell::Posix)), "cargo run");

        let n = tmp("node");
        fs::write(n.join("package.json"), r#"{"scripts":{"build":"x","dev":"vite"}}"#).unwrap();
        fs::write(n.join("main.js"), "").unwrap();
        assert_eq!(cmd(detect(Some(&n), Some(&n.join("main.js")), Shell::Posix)), "npm run dev");
        let plain = tmp("plainjs");
        assert!(cmd(detect(Some(&plain), Some(&plain.join("a.js")), Shell::Posix)).starts_with("node a.js"));

        let py = tmp("django");
        fs::write(py.join("manage.py"), "").unwrap();
        assert!(cmd(detect(Some(&py), None, Shell::Posix)).contains("manage.py runserver"));
        let empty = tmp("empty");
        assert_eq!(detect(Some(&empty), None, Shell::Posix), None);
        for x in [d, n, plain, py, empty] {
            let _ = fs::remove_dir_all(x);
        }
    }
}
