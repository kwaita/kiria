//! Generic Debug Adapter Protocol client for installed DAP adapters.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};

use eframe::egui::{self, RichText};
use serde_json::{json, Value};

use crate::highlight::Lang;
use crate::lsp::plain_path;
use crate::lsp::{read_frame, write_frame};

#[derive(Clone)]
pub enum Action {
    Start,
    Continue,
    StepOver,
    StepInto,
    StepOut,
    Stop,
    ToggleBreakpoint(PathBuf, usize),
    /// Show this place in the editor.
    Goto(PathBuf, usize),
}

pub struct Debugger {
    pub status: String,
    /// 1-based lines per file. A file stays listed, possibly empty, until the
    /// adapter has been told.
    breakpoints: BTreeMap<PathBuf, BTreeSet<usize>>,
    pub frames: Vec<(String, usize, u64)>,
    pub variables: Vec<String>,
    pub output: Vec<String>,
    client: Option<Client>,
    source: Option<PathBuf>,
    root: Option<PathBuf>,
    launch: Option<Value>,
    thread_id: Option<u64>,
}

impl Default for Debugger {
    fn default() -> Self {
        Self {
            status: "No active debug session".into(),
            breakpoints: BTreeMap::new(),
            frames: Vec::new(),
            variables: Vec::new(),
            output: Vec::new(),
            client: None,
            source: None,
            root: None,
            launch: None,
            thread_id: None,
        }
    }
}

impl Debugger {
    pub fn is_active(&self) -> bool {
        self.client.is_some()
    }

    pub fn start(
        &mut self,
        adapter_command: &str,
        launch_config: &str,
        root: &Path,
        program: &Path,
        lang: Lang,
    ) -> Result<(), String> {
        self.stop();
        let command = if adapter_command.trim().is_empty() {
            default_adapter(lang).ok_or_else(|| {
                format!("Set a DAP adapter command for {} in Settings.", lang.name())
            })?
        } else {
            adapter_command.to_owned()
        };
        let mut parts = command.split_whitespace();
        let executable = parts.next().ok_or("The debug adapter command is empty")?;
        let args: Vec<_> = parts.collect();

        let mut launch = if launch_config.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str::<Value>(launch_config)
                .map_err(|e| format!("Debug launch config is not valid JSON: {e}"))?
        };
        if !launch.is_object() {
            return Err("Debug launch config must be a JSON object.".into());
        }
        replace_placeholders(&mut launch, root, program);
        launch
            .as_object_mut()
            .unwrap()
            .entry("program")
            .or_insert_with(|| Value::String(plain_path(program)));
        launch
            .as_object_mut()
            .unwrap()
            .entry("cwd")
            .or_insert_with(|| Value::String(root.to_string_lossy().into_owned()));

        let client = Client::spawn(executable, &args, root)?;
        self.source = Some(program.to_path_buf());
        self.root = Some(root.to_path_buf());
        self.launch = Some(launch);
        self.frames.clear();
        self.variables.clear();
        self.output.clear();
        self.thread_id = None;
        self.status = format!(
            "Starting {}",
            program
                .file_name()
                .map(|name| name.to_string_lossy())
                .unwrap_or_default()
        );
        self.client = Some(client);
        self.request(
            "initialize",
            json!({
                "clientID": "kiria",
                "clientName": "Kiria",
                "adapterID": adapter_id(lang),
                "pathFormat": "path",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "supportsVariableType": true,
                "supportsRunInTerminalRequest": false,
                "supportsProgressReporting": false
            }),
        )?;
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(client) = &mut self.client {
            let _ = client.request(
                "disconnect",
                json!({"restart": false, "terminateDebuggee": true}),
            );
        }
        self.client = None;
        self.thread_id = None;
        self.status = "Debug session stopped".into();
    }

    fn request(&mut self, command: &str, arguments: Value) -> Result<u64, String> {
        self.client
            .as_mut()
            .ok_or_else(|| "No active debug session.".to_owned())?
            .request(command, arguments)
    }

    pub fn action(&mut self, action: Action) -> Result<(), String> {
        match action {
            Action::Start => {
                return Err("Use the Start Debugging command to choose the active file.".into())
            }
            Action::Continue => {
                let thread = self.thread_id.ok_or("No stopped thread to continue.")?;
                self.request("continue", json!({"threadId": thread}))?;
                self.status = "Continuing…".into();
            }
            Action::StepOver => self.step("next")?,
            Action::StepInto => self.step("stepIn")?,
            Action::StepOut => self.step("stepOut")?,
            Action::Stop => self.stop(),
            Action::ToggleBreakpoint(path, line) => {
                let lines = self.breakpoints.entry(path.clone()).or_default();
                if !lines.remove(&line) {
                    lines.insert(line.max(1));
                }
                if self.client.is_some() {
                    self.send_breakpoints(&path)?;
                }
            }
            Action::Goto(..) => {} // handled by the app
        }
        Ok(())
    }

    pub fn breakpoints_in(&self, path: &Path) -> Option<&BTreeSet<usize>> {
        self.breakpoints.get(path)
    }

    /// Keeps breakpoints on their code when `delta` lines are inserted (or
    /// removed) so that the caret ends up on `caret_line`.
    pub fn shift_breakpoints(&mut self, path: &Path, caret_line: usize, delta: isize) {
        let Some(lines) = self.breakpoints.get_mut(path) else { return };
        // Lines after the one the edit started on move; removed ones vanish.
        let start = caret_line.saturating_add_signed(-delta.max(0));
        let moved = lines
            .iter()
            .filter_map(|&l| {
                if l <= start {
                    Some(l)
                } else {
                    let to = l.saturating_add_signed(delta);
                    (to > start).then_some(to)
                }
            })
            .collect();
        if *lines != moved {
            *lines = moved;
            if self.client.is_some() {
                let _ = self.send_breakpoints(path);
            }
        }
    }

    fn step(&mut self, command: &str) -> Result<(), String> {
        let thread = self.thread_id.ok_or("The program is not stopped.")?;
        self.request(command, json!({"threadId": thread}))?;
        self.status = format!("{command}…");
        Ok(())
    }

    fn send_breakpoints(&mut self, path: &Path) -> Result<(), String> {
        let lines: Vec<_> = self
            .breakpoints
            .get(path)
            .into_iter()
            .flatten()
            .map(|line| json!({"line": line}))
            .collect();
        self.request(
            "setBreakpoints",
            json!({"source": {"path": plain_path(path)}, "breakpoints": lines}),
        )?;
        Ok(())
    }

    pub fn poll(&mut self) {
        let messages = match &mut self.client {
            Some(client) => client.poll(),
            None => return,
        };
        for message in messages {
            if message.get("__closed").is_some() {
                self.status = "Debug adapter exited".into();
                self.client = None;
                break;
            }
            if let Some(err) = message.get("__error").and_then(Value::as_str) {
                self.status = format!("Debug adapter: {err}");
                continue;
            }
            if message.get("type").and_then(Value::as_str) == Some("event") {
                match message
                    .get("event")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                {
                    "initialized" => {
                        for path in self.breakpoints.keys().cloned().collect::<Vec<_>>() {
                            let _ = self.send_breakpoints(&path);
                        }
                        let _ = self.request("configurationDone", json!({}));
                    }
                    "stopped" => {
                        self.thread_id = message.pointer("/body/threadId").and_then(Value::as_u64);
                        self.status = message
                            .pointer("/body/description")
                            .and_then(Value::as_str)
                            .unwrap_or("Paused at breakpoint")
                            .to_owned();
                        if let Some(thread) = self.thread_id {
                            let _ = self.request(
                                "stackTrace",
                                json!({"threadId": thread, "startFrame": 0, "levels": 20}),
                            );
                        }
                    }
                    "continued" => {
                        self.frames.clear();
                        self.variables.clear();
                        self.status = "Running".into();
                    }
                    "output" => {
                        if let Some(text) = message.pointer("/body/output").and_then(Value::as_str)
                        {
                            push_output(&mut self.output, text);
                        }
                    }
                    "terminated" | "exited" => {
                        self.status = "Program exited".into();
                        self.client = None;
                        break;
                    }
                    _ => {}
                }
                continue;
            }
            if message.get("type").and_then(Value::as_str) != Some("response") {
                continue;
            }
            let Some(command) =
                message
                    .get("request_seq")
                    .and_then(Value::as_u64)
                    .and_then(|seq| {
                        self.client
                            .as_mut()
                            .and_then(|client| client.pending.remove(&seq))
                    })
            else {
                continue;
            };
            if message.get("success").and_then(Value::as_bool) == Some(false) {
                self.status = message
                    .pointer("/body/error/format")
                    .and_then(Value::as_str)
                    .or_else(|| message.get("message").and_then(Value::as_str))
                    .unwrap_or("Debug adapter request failed")
                    .to_owned();
                continue;
            }
            match command.as_str() {
                "initialize" => {
                    let Some(launch) = self.launch.clone() else {
                        continue;
                    };
                    let _ = self.request("launch", launch);
                }
                "launch" => {
                    self.status = "Debug session launched".into();
                }
                "stackTrace" => {
                    let frames = message
                        .pointer("/body/stackFrames")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    self.frames = frames
                        .iter()
                        .filter_map(|f| {
                            Some((
                                f.get("name")?.as_str()?.to_owned(),
                                f.get("line").and_then(Value::as_u64).unwrap_or(0) as usize,
                                f.get("id")?.as_u64()?,
                            ))
                        })
                        .collect();
                    if let Some(frame) = self.frames.first() {
                        let _ = self.request("scopes", json!({"frameId": frame.2}));
                    }
                }
                "scopes" => {
                    if let Some(reference) = message
                        .pointer("/body/scopes/0/variablesReference")
                        .and_then(Value::as_u64)
                    {
                        let _ = self.request("variables", json!({"variablesReference": reference}));
                    }
                }
                "variables" => {
                    self.variables = message
                        .pointer("/body/variables")
                        .and_then(Value::as_array)
                        .map(|vars| {
                            vars.iter()
                                .take(100)
                                .map(|v| {
                                    let name = v.get("name").and_then(Value::as_str).unwrap_or("?");
                                    let value =
                                        v.get("value").and_then(Value::as_str).unwrap_or("");
                                    format!("{name} = {value}")
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                }
                _ => {}
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, current: Option<(&Path, usize)>) -> Vec<Action> {
        let mut actions = Vec::new();
        ui.vertical(|ui| {
            ui.add_space(8.0);
            ui.heading("Run and Debug");
            ui.label(RichText::new(&self.status).color(egui::Color32::GRAY));
            ui.horizontal_wrapped(|ui| {
                if !self.is_active() && ui.button("Start Debugging").clicked() {
                    actions.push(Action::Start);
                }
                if self.is_active() {
                    if ui.button("Continue").clicked() {
                        actions.push(Action::Continue);
                    }
                    if ui.button("Step Over").clicked() {
                        actions.push(Action::StepOver);
                    }
                    if ui.button("Step Into").clicked() {
                        actions.push(Action::StepInto);
                    }
                    if ui.button("Step Out").clicked() {
                        actions.push(Action::StepOut);
                    }
                    if ui.button("Stop").clicked() {
                        actions.push(Action::Stop);
                    }
                }
            });
            ui.separator();
            if let Some((path, line)) = current {
                if ui.button(format!("Toggle Breakpoint at line {line}")).clicked() {
                    actions.push(Action::ToggleBreakpoint(path.to_path_buf(), line));
                }
            }
            ui.label(RichText::new("Or click left of a line number.").color(egui::Color32::GRAY));
            for (path, lines) in &self.breakpoints {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                for &line in lines {
                    ui.horizontal(|ui| {
                        if ui.link(format!("● {name}:{line}")).clicked() {
                            actions.push(Action::Goto(path.clone(), line));
                        }
                        if ui.small_button("×").on_hover_text("Remove breakpoint").clicked() {
                            actions.push(Action::ToggleBreakpoint(path.clone(), line));
                        }
                    });
                }
            }
            ui.separator();
            ui.collapsing("Call stack", |ui| {
                for (name, line, _) in &self.frames {
                    ui.label(format!("{name} · line {line}"));
                }
                if self.frames.is_empty() {
                    ui.label("The call stack appears when execution pauses.");
                }
            });
            ui.collapsing("Variables", |ui| {
                for variable in &self.variables {
                    ui.label(RichText::new(variable).monospace());
                }
                if self.variables.is_empty() {
                    ui.label("Variables appear when execution pauses.");
                }
            });
            ui.collapsing("Debug output", |ui| {
                for line in self.output.iter().rev().take(50).rev() {
                    ui.label(RichText::new(line).monospace().size(12.0));
                }
            });
        });
        actions
    }
}

const MAX_OUTPUT: usize = 200;

/// Appends a message, dropping the oldest beyond the limit.
fn push_output(output: &mut Vec<String>, text: &str) {
    output.push(text.to_owned());
    let extra = output.len().saturating_sub(MAX_OUTPUT);
    output.drain(..extra);
}

struct Client {
    tx: Sender<Value>,
    rx: Receiver<Value>,
    next_seq: u64,
    pending: HashMap<u64, String>,
}

impl Client {
    fn spawn(program: &str, args: &[&str], root: &Path) -> Result<Self, String> {
        let mut child = Command::new(program)
            .args(args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start debug adapter `{program}`: {e}"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or("Could not open debug adapter stdin")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("Could not open debug adapter stdout")?;
        let (tx, command_rx) = channel::<Value>();
        let (event_tx, rx) = channel::<Value>();
        let writer_events = event_tx.clone();
        std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(stdout);
            loop {
                match read_frame(&mut reader) {
                    Ok(Some(message)) => {
                        if event_tx.send(message).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = event_tx.send(json!({"__closed": true}));
                        break;
                    }
                    Err(error) => {
                        let _ = event_tx.send(json!({"__error": error.to_string()}));
                        break;
                    }
                }
            }
        });
        std::thread::spawn(move || {
            while let Ok(message) = command_rx.recv() {
                if let Err(error) = write_frame(&mut stdin, &message) {
                    let _ = writer_events.send(json!({"__error": error.to_string()}));
                    break;
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });
        Ok(Self {
            tx,
            rx,
            next_seq: 1,
            pending: HashMap::new(),
        })
    }

    fn request(&mut self, command: &str, arguments: Value) -> Result<u64, String> {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.pending.insert(seq, command.to_owned());
        self.tx
            .send(json!({
                "seq": seq,
                "type": "request",
                "command": command,
                "arguments": arguments
            }))
            .map_err(|e| format!("Debug adapter stopped: {e}"))?;
        Ok(seq)
    }

    fn poll(&mut self) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(message) = self.rx.try_recv() {
            out.push(message);
        }
        out
    }
}

fn default_adapter(lang: Lang) -> Option<String> {
    match lang {
        Lang::Rust => Some("lldb-dap".into()),
        Lang::Python => Some("python3 -m debugpy.adapter".into()),
        _ => None,
    }
}

fn adapter_id(lang: Lang) -> &'static str {
    match lang {
        Lang::Rust => "lldb",
        Lang::Python => "python",
        _ => "unknown",
    }
}

fn replace_placeholders(value: &mut Value, root: &Path, file: &Path) {
    match value {
        Value::String(text) => {
            *text = text
                .replace("${file}", &file.to_string_lossy())
                .replace("${workspaceFolder}", &root.to_string_lossy());
        }
        Value::Array(values) => {
            for value in values {
                replace_placeholders(value, root, file);
            }
        }
        Value::Object(map) => {
            for value in map.values_mut() {
                replace_placeholders(value, root, file);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_placeholders_expand_without_shell_interpolation() {
        let mut value =
            json!({"program": "${file}", "cwd": "${workspaceFolder}", "args": ["${file}"]});
        replace_placeholders(&mut value, Path::new("/work"), Path::new("/work/main.rs"));
        assert_eq!(value["program"], "/work/main.rs");
        assert_eq!(value["cwd"], "/work");
        assert_eq!(value["args"][0], "/work/main.rs");
    }

    #[test]
    fn output_keeps_the_newest_messages() {
        let mut out = Vec::new();
        for i in 0..MAX_OUTPUT + 5 {
            push_output(&mut out, &i.to_string());
        }
        assert_eq!(out.len(), MAX_OUTPUT);
        assert_eq!(out[0], "5");
        assert_eq!(out.last().unwrap(), "204");
    }

    #[test]
    fn common_adapters_are_selected_for_rust_and_python() {
        assert_eq!(default_adapter(Lang::Rust).as_deref(), Some("lldb-dap"));
        assert_eq!(
            default_adapter(Lang::Python).as_deref(),
            Some("python3 -m debugpy.adapter")
        );
        assert!(default_adapter(Lang::Js).is_none());
    }
}

#[cfg(test)]
mod breakpoint_tests {
    use super::*;

    fn lines(d: &Debugger, p: &Path) -> Vec<usize> {
        d.breakpoints_in(p).unwrap().iter().copied().collect()
    }

    #[test]
    fn breakpoints_are_per_file_and_follow_edits() {
        let (a, b) = (PathBuf::from("a.py"), PathBuf::from("b.py"));
        let mut d = Debugger::default();
        for l in [2, 5, 9] {
            d.action(Action::ToggleBreakpoint(a.clone(), l)).unwrap();
        }
        d.action(Action::ToggleBreakpoint(b.clone(), 5)).unwrap();
        // Two new lines, caret ends on line 5 (typed at line 3).
        d.shift_breakpoints(&a, 5, 2);
        assert_eq!(lines(&d, &a), [2, 7, 11]);
        assert_eq!(lines(&d, &b), [5]);
        // Lines 6..=8 deleted, caret ends on line 5.
        d.shift_breakpoints(&a, 5, -3);
        assert_eq!(lines(&d, &a), [2, 8]);
    }

    /// Needs `python3 -m debugpy`: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn real_debugpy_stops_at_a_breakpoint() {
        let dir = std::env::temp_dir().join(format!("kiria-dap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("main.py");
        std::fs::write(&file, "answer = 41\nanswer += 1\nprint('value', answer)\n").unwrap();
        let mut d = Debugger::default();
        d.action(Action::ToggleBreakpoint(file.clone(), 3)).unwrap();
        d.start("", "", &dir, &file, Lang::Python).unwrap();

        let wait = |d: &mut Debugger, done: &dyn Fn(&Debugger) -> bool| {
            let start = std::time::Instant::now();
            while !done(d) {
                assert!(start.elapsed().as_secs() < 40, "stuck: {} {:?}", d.status, d.output);
                d.poll();
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        };
        wait(&mut d, &|d| !d.variables.is_empty());
        assert_eq!(d.frames[0].1, 3);
        assert!(d.variables.iter().any(|v| v == "answer = 42"), "{:?}", d.variables);
        d.action(Action::Continue).unwrap();
        wait(&mut d, &|d| !d.is_active());
        assert!(d.output.iter().any(|l| l.contains("value")), "{:?}", d.output);
        let _ = std::fs::remove_dir_all(dir);
    }
}
