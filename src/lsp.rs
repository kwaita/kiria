//! Small stdio Language Server Protocol client for common external servers.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};

use serde_json::{json, Value};

use crate::highlight::{Code, Lang};

const MAX_FRAME: usize = 32 * 1024 * 1024;

pub struct Event {
    pub root: PathBuf,
    pub lang: Lang,
    pub id: Option<u64>,
    pub method: Option<String>,
    pub result: Option<Value>,
    pub error: Option<String>,
    pub params: Option<Value>,
}

/// One problem reported by a server. Positions are LSP's: 0-based line and
/// UTF-16 column.
#[derive(Clone, Debug, PartialEq)]
pub struct Diag {
    pub start: (usize, usize),
    pub end: (usize, usize),
    /// 1 error, 2 warning, 3 information, 4 hint.
    pub severity: u8,
    pub message: String,
}

/// A [`Diag`] located in the current text, as char offsets.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub start: usize,
    pub end: usize,
    /// 0-based.
    pub line: usize,
    pub severity: u8,
    pub message: String,
}

/// The form of a path used to match a server's URI with an open document.
pub fn diag_key(path: &Path) -> PathBuf {
    let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let plain = plain_path(&full);
    if cfg!(windows) {
        PathBuf::from(plain.to_lowercase())
    } else {
        full
    }
}

/// A path without Windows' `\\?\` prefix, which other programs choke on.
pub fn plain_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    match s.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned(),
    }
}

/// Reads the params of `textDocument/publishDiagnostics`.
pub fn parse_diagnostics(params: &Value) -> Option<(PathBuf, Vec<Diag>)> {
    let path = path_from_uri(params.get("uri")?.as_str()?)?;
    let point = |v: &Value| Some((v.get("line")?.as_u64()? as usize, v.get("character")?.as_u64()? as usize));
    let diags = params
        .get("diagnostics")?
        .as_array()?
        .iter()
        .filter_map(|d| {
            Some(Diag {
                start: point(d.pointer("/range/start")?)?,
                end: point(d.pointer("/range/end")?)?,
                severity: d.get("severity").and_then(Value::as_u64).unwrap_or(1).clamp(1, 4) as u8,
                message: d.get("message")?.as_str()?.to_owned(),
            })
        })
        .collect();
    Some((diag_key(&path), diags))
}

/// Places diagnostics in `text`, sorted by position. Positions past the end
/// (the text moved on since the server looked) are clamped.
pub fn marks(text: &str, diags: &[Diag]) -> Vec<Mark> {
    let mut lines = Vec::new(); // (first char offset, line)
    let mut offset = 0;
    for line in text.split('\n') {
        lines.push((offset, line));
        offset += line.chars().count() + 1;
    }
    let locate = |(line, col): (usize, usize)| {
        let line = line.min(lines.len() - 1);
        let (first, content) = lines[line];
        let mut units = 0;
        let chars = content
            .chars()
            .take_while(|c| {
                units += c.len_utf16();
                units <= col
            })
            .count();
        (first + chars, line)
    };
    let mut out: Vec<Mark> = diags
        .iter()
        .map(|d| {
            let (start, line) = locate(d.start);
            let end = locate(d.end).0.max(start);
            Mark { start, end, line, severity: d.severity, message: d.message.clone() }
        })
        .collect();
    out.sort_by_key(|m| (m.start, m.severity));
    out
}

#[derive(Default)]
pub struct LspManager {
    clients: HashMap<(PathBuf, Lang), Client>,
    failed: HashMap<(PathBuf, Lang), String>,
    pub status: Option<String>,
}


impl LspManager {
    pub fn clear(&mut self) {
        self.clients.clear();
        self.failed.clear();
        self.status = None;
    }

    pub fn sync_document(
        &mut self,
        root: &Path,
        path: &Path,
        lang: Lang,
        text: &str,
        rev: u64,
        custom_command: &str,
    ) {
        if !server_supported(lang, custom_command) {
            return;
        }
        let key = (root.to_path_buf(), server_lang(lang));
        if !self.clients.contains_key(&key) && !self.failed.contains_key(&key) {
            match Client::spawn(root, lang, custom_command) {
                Ok(client) => {
                    self.clients.insert(key.clone(), client);
                    self.status = Some(format!("{} language server starting", lang.name()));
                }
                Err(e) => {
                    self.status = Some(e.clone());
                    self.failed.insert(key.clone(), e);
                }
            }
        }
        if let Some(client) = self.clients.get_mut(&key) {
            client.sync_document(path, text, rev);
        }
    }

    /// Tells servers about documents that are no longer open.
    pub fn retain_documents(&mut self, open: &HashSet<&Path>) {
        for client in self.clients.values_mut() {
            client.retain_documents(open);
        }
    }

    pub fn request(
        &mut self,
        root: &Path,
        lang: Lang,
        method: &str,
        params: Value,
    ) -> Result<u64, String> {
        self.clients
            .get_mut(&(root.to_path_buf(), lang))
            .ok_or_else(|| format!("{} language server is not running", lang.name()))?
            .request(method, params)
    }

    pub fn poll(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        for ((root, lang), client) in &mut self.clients {
            let was_ready = client.ready;
            let events = client.poll();
            if client.ready && !was_ready {
                self.status = None;
            }
            for event in events {
                if let Some(error) = &event.error {
                    self.status = Some(error.clone());
                }
                out.push(Event {
                    root: root.clone(),
                    lang: *lang,
                    id: event.id,
                    method: event.method,
                    result: event.result,
                    error: event.error,
                    params: event.params,
                });
            }
        }
        out
    }
}

struct Client {
    tx: Sender<Value>,
    rx: Receiver<Value>,
    next_id: u64,
    pending: HashMap<u64, String>,
    ready: bool,
    queued_docs: HashMap<PathBuf, (String, u64)>,
    open_docs: HashMap<PathBuf, u64>,
    queued_requests: Vec<Value>,
    settings: Value,
    /// The exit has been reported; say it once.
    dead: bool,
}

struct RawEvent {
    id: Option<u64>,
    method: Option<String>,
    result: Option<Value>,
    error: Option<String>,
    params: Option<Value>,
}

impl Client {
    fn spawn(root: &Path, lang: Lang, custom: &str) -> Result<Self, String> {
        let (program, args) = if custom.trim().is_empty() {
            server_command(lang)
                .ok_or_else(|| format!("No default LSP server is configured for {}", lang.name()))?
        } else {
            let mut parts = custom.split_whitespace();
            let program = parts.next().ok_or("The LSP command is empty")?.to_owned();
            (program, parts.map(str::to_owned).collect())
        };
        let mut child = Command::new(&program)
            .args(&args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start LSP server `{program}`: {e}"))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or("Could not open LSP server stdin")?;
        let stdout = child
            .stdout
            .take()
            .ok_or("Could not open LSP server stdout")?;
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
                    Ok(None) => break,
                    Err(error) => {
                        let _ = event_tx.send(json!({"kiria_error": error.to_string()}));
                        break;
                    }
                }
            }
        });
        std::thread::spawn(move || {
            while let Ok(message) = command_rx.recv() {
                if message.get("method").and_then(Value::as_str) == Some("exit") {
                    let _ = write_frame(&mut stdin, &message);
                    break;
                }
                if let Err(error) = write_frame(&mut stdin, &message) {
                    let _ = writer_events.send(json!({"kiria_error": error.to_string()}));
                    break;
                }
            }
            let _ = child.kill();
            let _ = child.wait();
        });

        let client = Self {
            tx,
            rx,
            next_id: 2,
            pending: HashMap::from([(1, "initialize".to_owned())]),
            ready: false,
            queued_docs: HashMap::new(),
            open_docs: HashMap::new(),
            queued_requests: Vec::new(),
            settings: server_settings(lang),
            dead: false,
        };
        client.send(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "rootUri": file_uri(root),
                "rootPath": root.to_string_lossy(),
                "capabilities": {
                    "textDocument": {
                        "completion": {"completionItem": {"snippetSupport": false}},
                        "hover": {"contentFormat": ["markdown", "plaintext"]},
                        "synchronization": {"dynamicRegistration": false, "willSave": false, "didSave": false},
                        "definition": {"linkSupport": true},
                        "references": {},
                        "publishDiagnostics": {"relatedInformation": false},
                        "rename": {"prepareSupport": true},
                        "documentSymbol": {"hierarchicalDocumentSymbolSupport": true}
                    },
                    "workspace": {"applyEdit": false}
                }
            }
        }))?;
        Ok(client)
    }

    fn send(&self, message: Value) -> Result<(), String> {
        self.tx
            .send(message)
            .map_err(|e| format!("LSP server stopped: {e}"))
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<u64, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, method.to_owned());
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if self.ready {
            self.send(message)?;
        } else {
            self.queued_requests.push(message);
        }
        Ok(id)
    }

    fn sync_document(&mut self, path: &Path, text: &str, rev: u64) {
        let previous = self.open_docs.get(path).copied();
        if !self.ready {
            if self.queued_docs.get(path).map(|(_, r)| *r) != Some(rev) {
                self.queued_docs
                    .insert(path.to_path_buf(), (text.to_owned(), rev));
            }
            return;
        }
        let uri = file_uri(path);
        if previous.is_none() {
            if self.notify(
                "textDocument/didOpen",
                json!({"textDocument": {"uri": uri, "languageId": language_id_for_path(path), "version": rev, "text": text}}),
            ).is_ok() {
                self.open_docs.insert(path.to_path_buf(), rev);
            }
        } else if previous != Some(rev)
            && self
                .notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": {"uri": uri, "version": rev},
                        "contentChanges": [{"text": text}]
                    }),
                )
                .is_ok()
            {
                self.open_docs.insert(path.to_path_buf(), rev);
            }
    }

    fn retain_documents(&mut self, open: &HashSet<&Path>) {
        self.queued_docs.retain(|p, _| open.contains(p.as_path()));
        let closed: Vec<PathBuf> =
            self.open_docs.keys().filter(|p| !open.contains(p.as_path())).cloned().collect();
        for path in closed {
            self.open_docs.remove(&path);
            let _ = self.notify("textDocument/didClose", json!({"textDocument": {"uri": file_uri(&path)}}));
        }
    }

    /// Answers a request from the server; an unanswered one can stall it.
    fn reply(&self, id: &Value, method: &str, params: Option<&Value>) {
        let response = match method {
            "workspace/configuration" => {
                let items = params.and_then(|p| p.get("items")).and_then(Value::as_array);
                let values: Vec<Value> = items
                    .into_iter()
                    .flatten()
                    .map(|item| {
                        let section = item.get("section").and_then(Value::as_str).unwrap_or("");
                        section
                            .split('.')
                            .try_fold(&self.settings, |v, key| v.get(key))
                            .cloned()
                            .unwrap_or(Value::Null)
                    })
                    .collect();
                json!({"jsonrpc": "2.0", "id": id, "result": values})
            }
            "client/registerCapability" | "client/unregisterCapability" | "window/workDoneProgress/create" => {
                json!({"jsonrpc": "2.0", "id": id, "result": null})
            }
            _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported"}}),
        };
        let _ = self.send(response);
    }

    fn poll(&mut self) -> Vec<RawEvent> {
        let mut out = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(message) => {
                    if let Some(error) = message.get("kiria_error").and_then(Value::as_str) {
                        out.push(RawEvent {
                            id: None,
                            method: None,
                            result: None,
                            error: Some(format!("LSP transport failed: {error}")),
                            params: None,
                        });
                        continue;
                    }
                    if let Some(method) = message.get("method").and_then(Value::as_str) {
                        // Server requests have their own ids: never match them to ours.
                        if let Some(id) = message.get("id") {
                            self.reply(id, method, message.get("params"));
                            continue;
                        }
                        out.push(RawEvent {
                            id: None,
                            method: Some(method.to_owned()),
                            result: None,
                            error: None,
                            params: message.get("params").cloned(),
                        });
                        continue;
                    }
                    let Some(id) = message.get("id").and_then(Value::as_u64) else {
                        continue;
                    };
                    let method = self.pending.remove(&id);
                    let result = message.get("result").cloned();
                    let error = message.get("error").map(|e| {
                        e.get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("Language server request failed")
                            .to_owned()
                    });
                    if id == 1 && error.is_none() {
                        self.ready = true;
                        let _ = self.notify("initialized", json!({}));
                        let _ = self.notify(
                            "workspace/didChangeConfiguration",
                            json!({"settings": self.settings}),
                        );
                        let docs = std::mem::take(&mut self.queued_docs);
                        for (path, (text, rev)) in docs {
                            self.sync_document(&path, &text, rev);
                        }
                        for request in std::mem::take(&mut self.queued_requests) {
                            let _ = self.send(request);
                        }
                    }
                    out.push(RawEvent {
                        id: Some(id),
                        method,
                        result,
                        error,
                        params: None,
                    });
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if std::mem::replace(&mut self.dead, true) {
                        break;
                    }
                    out.push(RawEvent {
                        id: None,
                        method: None,
                        result: None,
                        error: Some("LSP server exited.".to_owned()),
                        params: None,
                    });
                    break;
                }
            }
        }
        out
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.tx.send(json!({"jsonrpc": "2.0", "method": "exit"}));
    }
}

fn server_command(lang: Lang) -> Option<(String, Vec<String>)> {
    let (program, args): (&str, &[&str]) = match lang {
        Lang::Rust => ("rust-analyzer", &[]),
        Lang::Python => ("basedpyright-langserver", &["--stdio"]),
        Lang::Js | Lang::Ts => ("typescript-language-server", &["--stdio"]),
        Lang::Html => ("vscode-html-language-server", &["--stdio"]),
        Lang::Css => ("vscode-css-language-server", &["--stdio"]),
        Lang::Json => ("vscode-json-language-server", &["--stdio"]),
        Lang::Yaml => ("yaml-language-server", &["--stdio"]),
        Lang::Toml => ("taplo", &["lsp", "stdio"]),
        Lang::Code(Code::C | Code::Cpp) => ("clangd", &[]),
        Lang::Code(Code::Go) => ("gopls", &[]),
        _ => return None,
    };
    Some((
        program.to_owned(),
        args.iter().map(|s| (*s).to_owned()).collect(),
    ))
}

fn server_supported(lang: Lang, custom_command: &str) -> bool {
    lang != Lang::None && (!custom_command.trim().is_empty() || server_command(lang).is_some())
}

fn server_settings(lang: Lang) -> Value {
    match lang {
        Lang::Python => {
            let excluded = [
                "**/venv/**",
                "**/.venv/**",
                "**/__pycache__/**",
                "**/build/**",
                "**/dist/**",
            ];
            json!({
                "python": {"analysis": {"exclude": excluded}},
                "basedpyright": {"analysis": {"exclude": excluded}}
            })
        }
        Lang::Rust => json!({
            "rust-analyzer": {
                "files": {
                    "excludeDirs": ["venv", ".venv", "__pycache__", "build", "dist", "target"]
                }
            }
        }),
        _ => json!({}),
    }
}

pub fn position(text: &str, char_offset: usize) -> Value {
    let mut line = 0usize;
    let mut character = 0usize;
    for ch in text.chars().take(char_offset) {
        if ch == '\n' {
            line += 1;
            character = 0;
        } else {
            character += ch.len_utf16();
        }
    }
    json!({"line": line, "character": character})
}

pub fn text_document_position(path: &Path, text: &str, char_offset: usize) -> Value {
    json!({
        "textDocument": {"uri": file_uri(path)},
        "position": position(text, char_offset)
    })
}

/// One server handles both JavaScript and TypeScript.
pub fn server_lang(lang: Lang) -> Lang {
    if lang == Lang::Ts { Lang::Js } else { lang }
}

fn language_id_for_path(path: &Path) -> &'static str {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "jsx" => return "javascriptreact",
        "tsx" => return "typescriptreact",
        _ => {}
    }
    match Lang::from_path(Some(path)) {
        Lang::Rust => "rust",
        Lang::Python => "python",
        Lang::Js => "javascript",
        Lang::Ts => "typescript",
        Lang::Html => "html",
        Lang::Css => "css",
        Lang::Json => "json",
        Lang::Yaml => "yaml",
        Lang::Toml => "toml",
        Lang::Sql => "sql",
        Lang::Shell => "shellscript",
        Lang::Markdown => "markdown",
        Lang::Code(code) => code.language_id(),
        Lang::None => "plaintext",
    }
}

pub fn file_uri(path: &Path) -> String {
    let absolute = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    uri_from_str(&absolute.to_string_lossy(), cfg!(windows))
}

fn uri_from_str(path: &str, windows: bool) -> String {
    let path = if windows {
        // `canonicalize` returns verbatim paths (`\\?\C:\..`), which are not URIs.
        let plain = match path.strip_prefix(r"\\?\UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => path.strip_prefix(r"\\?\").unwrap_or(path).to_owned(),
        };
        plain.replace('\\', "/")
    } else {
        path.to_owned()
    };
    let mut encoded = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'_' | b'.' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    if windows && encoded.starts_with("//") {
        format!("file:{encoded}") // UNC: file://server/share/..
    } else if windows {
        format!("file:///{encoded}")
    } else {
        format!("file://{encoded}")
    }
}

pub fn path_from_uri(uri: &str) -> Option<PathBuf> {
    str_from_uri(uri, cfg!(windows)).map(PathBuf::from)
}

fn str_from_uri(uri: &str, windows: bool) -> Option<String> {
    let encoded = uri.strip_prefix("file://")?;
    let bytes = encoded.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(decoded).ok()?;
    if !windows {
        return Some(path);
    }
    let path = match path.strip_prefix('/') {
        Some(drive) => drive.to_owned(),
        None => format!("//{path}"), // had a host: UNC
    };
    Some(path.replace('/', "\\"))
}

pub(crate) fn write_frame(writer: &mut impl Write, value: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(value)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

pub(crate) fn read_frame(reader: &mut impl BufRead) -> std::io::Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            return Ok(None);
        }
        if header == "\r\n" || header == "\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?,
                );
            }
        }
    }
    let length = length.ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "missing Content-Length")
    })?;
    if length > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "LSP frame exceeds size limit",
        ));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn lsp_position_uses_utf16_code_units() {
        assert_eq!(position("é😀x\nλ", 3), json!({"line": 0, "character": 4}));
        assert_eq!(position("é😀x\nλ", 5), json!({"line": 1, "character": 1}));
    }

    #[test]
    fn parses_framed_messages_and_rejects_oversized_content() {
        let bytes = b"Content-Length: 7\r\n\r\n{\"a\":1}";
        assert_eq!(
            read_frame(&mut Cursor::new(bytes)).unwrap(),
            Some(json!({"a": 1}))
        );
        let big = format!("Content-Length: {}\r\n\r\n", MAX_FRAME + 1);
        assert!(read_frame(&mut Cursor::new(big)).is_err());
    }

    #[test]
    fn selects_common_servers_for_supported_languages() {
        assert_eq!(server_command(Lang::Rust).unwrap().0, "rust-analyzer");
        assert_eq!(
            server_command(Lang::Python).unwrap().0,
            "basedpyright-langserver"
        );
        assert!(server_command(Lang::Markdown).is_none());
    }

    #[test]
    fn only_supported_files_start_a_default_server() {
        assert!(server_supported(Lang::Rust, ""));
        assert!(!server_supported(Lang::Markdown, ""));
        assert!(!server_supported(Lang::None, "custom-lsp"));
        assert!(server_supported(Lang::Markdown, "custom-lsp"));
    }

    #[test]
    fn language_server_settings_exclude_generated_and_environment_dirs() {
        let python = server_settings(Lang::Python);
        assert!(python["python"]["analysis"]["exclude"]
            .as_array()
            .unwrap()
            .iter()
            .any(|path| path == "**/__pycache__/**"));
        let rust = server_settings(Lang::Rust);
        assert!(rust["rust-analyzer"]["files"]["excludeDirs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|path| path == "target"));
    }

    #[test]
    fn diagnostics_map_utf16_columns_to_chars() {
        let d = |start, end| Diag { start, end, severity: 1, message: "m".into() };
        // The emoji is one char but two UTF-16 units.
        let m = marks("a\n\u{1F600}bc", &[d((1, 2), (1, 3)), d((9, 0), (9, 4))]);
        assert_eq!((m[1].start, m[1].end, m[1].line), (3, 4, 1));
        assert!(m[0].end <= 5);
    }

    /// Needs `basedpyright-langserver` on PATH: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn real_python_server_reports_clears_and_completes() {
        let dir = std::env::temp_dir().join(format!("kiria-lsp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("main.py");
        let broken = "import os\n\ndef f() -> int:\n    return \"no\"\n\nos.pa";
        std::fs::write(&file, broken).unwrap();
        let mut lsp = LspManager::default();
        lsp.sync_document(&dir, &file, Lang::Python, broken, 1, "");

        let wait = |lsp: &mut LspManager, done: &dyn Fn(&Event) -> bool| {
            let start = std::time::Instant::now();
            while start.elapsed().as_secs() < 40 {
                for event in lsp.poll() {
                    assert!(event.error.is_none(), "{:?}", event.error);
                    if done(&event) {
                        return event;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            panic!("the language server did not answer");
        };
        let publishes = |e: &Event| e.method.as_deref() == Some("textDocument/publishDiagnostics");

        let event = wait(&mut lsp, &publishes);
        let (path, diags) = parse_diagnostics(&event.params.unwrap()).unwrap();
        assert_eq!(path, diag_key(&file));
        assert!(diags.iter().any(|d| d.severity == 1 && d.start.0 == 3), "{diags:?}");

        let at = broken.chars().count();
        let id = lsp
            .request(&dir, Lang::Python, "textDocument/completion", text_document_position(&file, broken, at))
            .unwrap();
        let event = wait(&mut lsp, &|e| e.id == Some(id));
        assert!(event.result.unwrap().to_string().contains("\"path\""));

        lsp.sync_document(&dir, &file, Lang::Python, "x = 1\n", 2, "");
        wait(&mut lsp, &|e| {
            publishes(e) && parse_diagnostics(e.params.as_ref().unwrap()).unwrap().1.is_empty()
        });
        lsp.retain_documents(&HashSet::new());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn windows_paths_become_proper_uris() {
        let uri = uri_from_str(r"\\?\C:\my code\a.rs", true);
        assert_eq!(uri, "file:///C:/my%20code/a.rs");
        assert_eq!(str_from_uri(&uri, true).unwrap(), r"C:\my code\a.rs");
        assert_eq!(str_from_uri("file:///c%3A/x.ts", true).unwrap(), r"c:\x.ts");
        let unc = uri_from_str(r"\\?\UNC\server\share\f.rs", true);
        assert_eq!(unc, "file://server/share/f.rs");
        assert_eq!(str_from_uri(&unc, true).unwrap(), r"\\server\share\f.rs");
    }

    #[test]
    fn typescript_gets_its_own_language_id() {
        assert_eq!(language_id_for_path(Path::new("a.ts")), "typescript");
        assert_eq!(language_id_for_path(Path::new("a.tsx")), "typescriptreact");
        assert_eq!(language_id_for_path(Path::new("a.jsx")), "javascriptreact");
        assert_eq!(server_lang(Lang::from_path(Some(Path::new("a.mts")))), Lang::Js);
    }

    #[test]
    fn file_uris_round_trip_spaces_and_unicode() {
        let path = PathBuf::from("/tmp/Kiria space/é.rs");
        assert_eq!(path_from_uri(&file_uri(&path)), Some(path));
    }
}
