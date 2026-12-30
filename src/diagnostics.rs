//! Syntax checks that feed the wavy red underlines.
//!
//! These are deliberately conservative heuristics, not full parsers: they
//! report things that are wrong in (almost) every dialect — unbalanced
//! brackets, unterminated strings and comments, mismatched HTML tags, bad
//! Python indentation, JSON that `serde_json` rejects — and stay quiet otherwise.

use crate::highlight::{tokenize, Kind, Lang};

/// A problem in the text. `start..end` are byte offsets (char offsets once
/// `Doc::diagnostics` has converted them) and never span a line break.
#[derive(Clone, Debug, PartialEq)]
pub struct Diag {
    pub start: usize,
    pub end: usize,
    pub message: String,
}

pub fn check(lang: Lang, text: &str) -> Vec<Diag> {
    let mut d = match lang {
        Lang::Json => check_json(text),
        Lang::Js | Lang::Ts => check_brackets(text, lang, true),
        Lang::Css => check_brackets(text, lang, false),
        Lang::Python => {
            let mut v = check_brackets(text, lang, false);
            if v.is_empty() {
                v = check_python(text);
            }
            v
        }
        Lang::Html => check_html(text),
        Lang::Rust | Lang::Sql => check_brackets(text, lang, false),
        Lang::Toml => check_toml(text),
        Lang::Yaml => check_yaml(text),
        // Left to language servers.
        Lang::Shell | Lang::Markdown | Lang::Code(_) | Lang::None => Vec::new(),
    };
    for x in &mut d {
        clamp_to_line(text, x);
    }
    d
}

/// Keeps a diagnostic on one line, and at least one character wide.
fn clamp_to_line(text: &str, d: &mut Diag) {
    d.start = d.start.min(text.len());
    while d.start > 0 && !text.is_char_boundary(d.start) {
        d.start -= 1;
    }
    let line_end = text[d.start..].find('\n').map(|i| d.start + i).unwrap_or(text.len());
    d.end = d.end.clamp(d.start, line_end);
    if d.end == d.start {
        // Widen to the next character (or the previous one at the end of a line).
        if let Some(c) = text[d.start..line_end].chars().next() {
            d.end = d.start + c.len_utf8();
        } else if let Some(c) = text[..d.start].chars().next_back().filter(|c| *c != '\n') {
            d.start -= c.len_utf8();
        }
    }
}

fn diag(start: usize, end: usize, msg: impl Into<String>) -> Diag {
    Diag { start, end, message: msg.into() }
}

/// The text with strings and comments blanked out (same byte length).
fn mask(text: &str, lang: Lang) -> (String, Vec<(usize, usize, Kind)>) {
    let spans: Vec<_> = tokenize(lang, text)
        .into_iter()
        .filter(|s| matches!(s.kind, Kind::String | Kind::Comment))
        .map(|s| (s.start, s.end, s.kind))
        .collect();
    let mut b = text.as_bytes().to_vec();
    for (s, e, _) in &spans {
        for x in &mut b[*s..*e] {
            if *x != b'\n' && *x < 0x80 {
                *x = b' ';
            } else if *x >= 0x80 {
                *x = b'?'; // keep the length; the result is only scanned for ASCII
            }
        }
    }
    (String::from_utf8_lossy(&b).into_owned(), spans)
}

// ------------------------------------------------------------ TOML / YAML

fn check_toml(text: &str) -> Vec<Diag> {
    match text.parse::<toml::Table>() {
        Ok(_) => Vec::new(),
        Err(e) => {
            let msg = e.message().to_string();
            let (start, end) = e.span().map(|r| (r.start, r.end)).unwrap_or((0, 1));
            vec![diag(start, end.max(start + 1), format!("Invalid TOML: {msg}"))]
        }
    }
}

/// YAML forbids tabs in indentation.
fn check_yaml(text: &str) -> Vec<Diag> {
    let mut off = 0;
    for line in text.split_inclusive('\n') {
        let lead = line.len() - line.trim_start_matches([' ', '\t']).len();
        if line[..lead].contains('\t') && !line.trim().is_empty() && !line.trim_start().starts_with('#') {
            return vec![diag(off, off + lead.max(1), "YAML does not allow tabs for indentation")];
        }
        off += line.len();
    }
    Vec::new()
}

// ---------------------------------------------------------------------- JSON

fn check_json(text: &str) -> Vec<Diag> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    let (masked, spans) = mask(text, Lang::Json);
    let has_comments = spans.iter().any(|s| s.2 == Kind::Comment);
    if has_comments {
        // JSON with comments (tsconfig, VS Code settings): only check brackets.
        return check_brackets(text, Lang::Json, false);
    }
    let _ = masked;
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(_) => Vec::new(),
        Err(e) => {
            let (line, col) = (e.line().max(1), e.column().max(1));
            let mut off = 0;
            for (i, l) in text.split_inclusive('\n').enumerate() {
                if i + 1 == line {
                    // serde columns are 1-based bytes; step back onto the offending token.
                    let mut at = (col - 1).min(l.trim_end_matches('\n').len());
                    while at > 0 && !l.is_char_boundary(at) {
                        at -= 1;
                    }
                    // "expected value" errors point just past the problem.
                    let msg = e.to_string();
                    let msg = msg.split(" at line").next().unwrap_or(&msg).to_string();
                    if at > 0 && l.as_bytes().get(at).is_none_or(|c| c.is_ascii_whitespace() || *c == b'}' || *c == b']') {
                        at -= 1;
                    }
                    let end = l[at..].find(|c: char| c.is_whitespace() || ",:]}".contains(c)).map(|n| n.max(1)).unwrap_or(1);
                    return vec![diag(off + at, off + at + end, format!("Invalid JSON: {msg}"))];
                }
                off += l.len();
            }
            vec![diag(text.len().saturating_sub(1), text.len(), format!("Invalid JSON: {e}"))]
        }
    }
}

// ------------------------------------------------- brackets (JS, CSS, Python)

fn check_brackets(text: &str, lang: Lang, js: bool) -> Vec<Diag> {
    let mut out = Vec::new();
    let (mut masked, spans) = mask(text, lang);
    if js {
        blank_regex_literals(&mut masked);
    }
    // JSX text ("Don't") would look like an unterminated string; skip that check there.
    let jsx_like = js && (text.contains("</") || text.contains("/>"));
    for (s, e, kind) in &spans {
        let src = &text[*s..*e];
        match kind {
            Kind::Comment if src.starts_with("/*") && !src.ends_with("*/") => {
                out.push(diag(*s, *s + 2, "Unterminated comment"));
            }
            Kind::String if !jsx_like => {
                let q = src.chars().next().unwrap_or(' ');
                let triple = src.starts_with("\"\"\"") || src.starts_with("'''");
                let closed = if triple {
                    src.len() >= 6 && src.ends_with(&src[..3])
                } else {
                    src.len() >= 2 && src.ends_with(q) && !ends_escaped(src)
                };
                let single_line = matches!(q, '"' | '\'') && !triple;
                // Python prefixes (r"", f'') come before the quote and are part of the span.
                if lang == Lang::Python && !matches!(q, '"' | '\'') {
                    continue;
                }
                if !closed && (single_line || triple) && !(js && q == '`') {
                    out.push(diag(*s, *s + 1, if triple { "Unterminated triple-quoted string" } else { "Unterminated string" }));
                }
            }
            _ => {}
        }
    }
    if !out.is_empty() {
        return out;
    }
    let mut stack: Vec<(u8, usize)> = Vec::new();
    for (i, &c) in masked.as_bytes().iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' => stack.push((c, i)),
            b')' | b']' | b'}' => {
                let want = match c {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                match stack.pop() {
                    Some((o, _)) if o == want => {}
                    Some((o, oi)) => {
                        out.push(diag(i, i + 1, format!("Unexpected '{}': the '{}' opened here is not closed", c as char, o as char)));
                        out.push(diag(oi, oi + 1, format!("'{}' is never closed", o as char)));
                        return out;
                    }
                    None => {
                        out.push(diag(i, i + 1, format!("Unmatched '{}'", c as char)));
                        return out;
                    }
                }
            }
            _ => {}
        }
    }
    for (o, i) in stack.iter().rev().take(3) {
        out.push(diag(*i, *i + 1, format!("'{}' is never closed", *o as char)));
    }
    out
}

/// Blanks `/.../flags` literals so their brackets are not counted.
fn blank_regex_literals(m: &mut String) {
    let mut b = std::mem::take(m).into_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1).is_some_and(|c| !matches!(c, b'/' | b'*' | b' ')) {
            let prev = b[..i].iter().rev().find(|c| **c != b' ' && **c != b'\t').copied();
            if prev.is_none_or(|c| b"(,=:[!&|?{};\n".contains(&c)) {
                let mut j = i + 1;
                let mut class = false;
                while j < b.len() && b[j] != b'\n' {
                    match b[j] {
                        b'\\' => j += 1,
                        b'[' => class = true,
                        b']' => class = false,
                        b'/' if !class => break,
                        _ => {}
                    }
                    j += 1;
                }
                if j < b.len() && b[j] == b'/' {
                    for x in &mut b[i + 1..j] {
                        *x = b' ';
                    }
                    i = j;
                }
            }
        }
        i += 1;
    }
    *m = String::from_utf8_lossy(&b).into_owned();
}

fn ends_escaped(s: &str) -> bool {
    let body = &s[..s.len() - 1];
    body.bytes().rev().take_while(|c| *c == b'\\').count() % 2 == 1
}

// -------------------------------------------------------------------- Python

fn check_python(text: &str) -> Vec<Diag> {
    let mut out = Vec::new();
    let (masked, _) = mask(text, Lang::Python);
    let mut depth: i32 = 0;
    let mut indents: Vec<usize> = vec![0];
    let mut prev_opens_block = false;
    let mut continued = false;
    let mut off = 0;
    for line in masked.split_inclusive('\n') {
        let start = off;
        off += line.len();
        let body = line.trim_end_matches(['\n', '\r']);
        let code = body.trim();
        let logical_start = depth == 0 && !continued;
        let ends_backslash = code.ends_with('\\');
        if logical_start && !code.is_empty() {
            let width = body
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .fold(0, |w, c| if c == '\t' { (w / 8 + 1) * 8 } else { w + 1 });
            let ws_len = body.len() - body.trim_start().len();
            let cur = *indents.last().unwrap();
            if width > cur {
                if prev_opens_block {
                    indents.push(width);
                } else {
                    out.push(diag(start, start + ws_len.max(1), "Unexpected indent"));
                    return out;
                }
            } else if width < cur {
                while indents.last().is_some_and(|w| *w > width) {
                    indents.pop();
                }
                if indents.last() != Some(&width) {
                    out.push(diag(start, start + ws_len.max(1), "Unindent does not match any outer indentation level"));
                    return out;
                }
            } else if prev_opens_block {
                // A block header followed by a line at the same level.
                out.push(diag(start + ws_len, start + ws_len + first_word(code).len().max(1), "Expected an indented block"));
                return out;
            }
            // Missing colon on block headers.
            let word = first_word(code);
            let header = matches!(
                word,
                "if" | "elif" | "else" | "while" | "for" | "def" | "class" | "try" | "except" | "finally" | "with"
            ) || (matches!(word, "async") && code.split_whitespace().nth(1).is_some_and(|w| matches!(w, "def" | "for" | "with")));
            let mut opens = false;
            if header {
                let (d_end, has_colon, ends_colon) = scan_line(code, depth);
                if d_end == 0 && !ends_backslash {
                    if !has_colon {
                        let e = start + body.trim_end().len();
                        out.push(diag(e.saturating_sub(1), e, format!("Expected ':' after '{word}' statement")));
                        return out;
                    }
                    opens = ends_colon;
                }
            }
            prev_opens_block = opens;
        } else if logical_start && code.is_empty() {
            // blank line: keep state
        }
        // Track bracket depth across lines.
        let (d, _, _) = scan_line(code, depth);
        depth = d;
        if depth < 0 {
            depth = 0;
        }
        // A header whose colon ended a multi-line bracketed line.
        if !logical_start && depth == 0 && !code.is_empty() && !continued {
            if code.ends_with(':') {
                prev_opens_block = true;
            }
        } else if logical_start && !code.is_empty() && !header_like(code) {
            prev_opens_block = false;
        }
        continued = ends_backslash;
    }
    out
}

fn header_like(code: &str) -> bool {
    code.ends_with(':') && matches!(first_word(code), "if" | "elif" | "else" | "while" | "for" | "def" | "class" | "try" | "except" | "finally" | "with" | "async" | "match" | "case")
}

fn first_word(code: &str) -> &str {
    let end = code.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(code.len());
    &code[..end]
}

/// (bracket depth after the line, has a ':' at depth 0, ends with ':')
fn scan_line(code: &str, mut depth: i32) -> (i32, bool, bool) {
    let mut colon = false;
    for c in code.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ':' if depth == 0 => colon = true,
            _ => {}
        }
    }
    (depth, colon, code.trim_end().ends_with(':'))
}

// ---------------------------------------------------------------------- HTML

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];
const OPTIONAL_CLOSE: &[&str] = &[
    "li", "p", "td", "th", "tr", "dt", "dd", "option", "optgroup", "thead", "tbody", "tfoot", "colgroup", "head", "body", "html",
];
const RAW: &[&str] = &["script", "style", "textarea", "title"];

fn check_html(text: &str) -> Vec<Diag> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut stack: Vec<(String, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if text[i..].starts_with("<!--") {
            match text[i + 4..].find("-->") {
                Some(e) => i += 4 + e + 3,
                None => {
                    out.push(diag(i, i + 4, "Unterminated comment"));
                    return out;
                }
            }
            continue;
        }
        let next = b.get(i + 1).copied().unwrap_or(b' ');
        if next == b'!' || next == b'?' || next == b'%' {
            i = text[i..].find('>').map(|e| i + e + 1).unwrap_or(b.len());
            continue;
        }
        let closing = next == b'/';
        let name_start = i + 1 + closing as usize;
        let name_len = text[name_start..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == ':' || c == '_'))
            .unwrap_or(text.len() - name_start);
        if name_len == 0 || !b[name_start].is_ascii_alphabetic() {
            i += 1; // a stray '<' in text
            continue;
        }
        let name = text[name_start..name_start + name_len].to_ascii_lowercase();
        // Find the end of the tag, honouring quoted attribute values.
        let mut j = name_start + name_len;
        let mut quote: Option<(u8, usize)> = None;
        let mut end = None;
        while j < b.len() {
            match (quote, b[j]) {
                (Some((q, _)), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, b'"') | (None, b'\'') => quote = Some((b[j], j)),
                (None, b'>') => {
                    end = Some(j);
                    break;
                }
                (None, b'<') if !closing => break, // tag never closed before the next one
                _ => {}
            }
            j += 1;
        }
        let Some(end) = end else {
            let (msg, at) = match quote {
                Some((_, q)) => ("Unterminated attribute value", q),
                None => ("Tag is missing its closing '>'", i),
            };
            out.push(diag(at, at + 1, msg));
            return out;
        };
        let self_closed = b[end - 1] == b'/';
        i = end + 1;
        if closing {
            if let Some(pos) = stack.iter().rposition(|(n, _, _)| *n == name) {
                for (n, s, l) in stack.drain(pos + 1..).rev() {
                    if !OPTIONAL_CLOSE.contains(&n.as_str()) {
                        out.push(diag(s, s + l + 1, format!("<{n}> is not closed")));
                    }
                }
                stack.pop();
            } else if !VOID.contains(&name.as_str()) {
                out.push(diag(name_start - 2, end + 1, format!("</{name}> has no matching opening tag")));
            }
        } else if !VOID.contains(&name.as_str()) && !self_closed {
            if RAW.contains(&name.as_str()) {
                // Skip the raw text up to the matching close tag.
                let close = format!("</{name}");
                let rest = text[i..].to_ascii_lowercase();
                match rest.find(&close) {
                    Some(p) => {
                        i += p;
                        stack.push((name.clone(), name_start - 1, name_len));
                    }
                    None => {
                        out.push(diag(name_start - 1, name_start + name_len, format!("<{name}> is not closed")));
                        return out;
                    }
                }
            } else {
                stack.push((name, name_start - 1, name_len));
            }
        }
        if out.len() > 20 {
            return out;
        }
    }
    for (n, s, l) in stack {
        if !OPTIONAL_CLOSE.contains(&n.as_str()) {
            out.push(diag(s, s + l + 1, format!("<{n}> is not closed")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msgs(lang: Lang, t: &str) -> Vec<String> {
        check(lang, t).into_iter().map(|d| d.message).collect()
    }

    #[test]
    fn valid_code_is_quiet() {
        assert!(msgs(Lang::Json, r#"{"a": [1, 2, {"b": null}]}"#).is_empty());
        assert!(msgs(Lang::Js, "const f = (a) => { return `x${a}` + \"it's\"; };\n// don't (\n").is_empty());
        assert!(msgs(Lang::Js, "const r = /[(]/g; x = a / (b / c);\n").is_empty());
        assert!(msgs(Lang::Css, "a { color: red; }\n/* ( */\n").is_empty());
        assert!(msgs(Lang::Python, "def f(x):\n    if x:\n        return [1,\n            2]\n    else:\n        pass\n\nclass A: pass\n").is_empty());
        assert!(msgs(Lang::Python, "x = '''a\n  b'''\nfor i in range(3):\n    print(i)\n").is_empty());
        assert!(msgs(Lang::Html, "<!doctype html><html><body><ul><li>a<li>b</ul><br><img src=x><p>t</p></body></html>").is_empty());
        assert!(msgs(Lang::Html, "<script>if (a < b) { x = '<div>'; }</script><svg><path d='M0 0'/></svg>").is_empty());
    }

    #[test]
    fn finds_real_errors() {
        assert!(!msgs(Lang::Json, r#"{"a": 1,}"#).is_empty());
        assert!(!msgs(Lang::Json, r#"{"a" 1}"#).is_empty());
        assert!(msgs(Lang::Js, "function f() {\n  if (x) {\n}\n")[0].contains("never closed"));
        assert!(msgs(Lang::Js, "let a = \"oops;\n")[0].contains("Unterminated string"));
        assert!(msgs(Lang::Js, "let a = (1 + 2));\n")[0].contains("Unmatched"));
        assert!(msgs(Lang::Css, "a { color: red;\n")[0].contains("never closed"));
        assert!(msgs(Lang::Python, "if x\n    pass\n")[0].contains("':'"));
        assert!(msgs(Lang::Python, "def f():\n    x = 1\n  y = 2\n")[0].contains("Unindent"));
        assert!(msgs(Lang::Python, "x = 1\n    y = 2\n")[0].contains("Unexpected indent"));
        assert!(msgs(Lang::Python, "def f():\npass\n")[0].contains("indented block"));
        assert!(msgs(Lang::Python, "x = (1,\n")[0].contains("never closed"));
        let h = msgs(Lang::Html, "<div><span></div>");
        assert!(h.iter().any(|m| m.contains("<span> is not closed")), "{h:?}");
        assert!(msgs(Lang::Html, "<p>a</b>")[0].contains("no matching"));
        assert!(msgs(Lang::Html, "<a href=\"x>t</a>")[0].contains("attribute"));
        assert!(msgs(Lang::Html, "<!-- x")[0].contains("comment"));
    }

    #[test]
    fn rust_toml_yaml_sql() {
        assert!(msgs(Lang::Rust, "fn main() { let c = '('; let s = \"{\"; }\n").is_empty());
        assert!(msgs(Lang::Rust, "fn f<'a>(x: &'a str) -> &'a str { x }\n").is_empty());
        assert!(msgs(Lang::Rust, "fn main() {\n    let x = 1;\n")[0].contains("never closed"));
        assert!(msgs(Lang::Toml, "[a]\nb = 1\n").is_empty());
        assert!(msgs(Lang::Toml, "[a]\nb = \n")[0].contains("TOML"));
        assert!(msgs(Lang::Yaml, "a:\n  - b\n").is_empty());
        assert!(msgs(Lang::Yaml, "a:\n\t- b\n")[0].contains("tabs"));
        assert!(msgs(Lang::Sql, "SELECT (1 + 2;\n")[0].contains("never closed"));
    }

    #[test]
    fn spans_stay_on_one_line_and_in_bounds() {
        for (l, t) in [(Lang::Js, "é(\n ü{\n"), (Lang::Html, "<é>\nx</ü>"), (Lang::Json, "{\"é\": }"), (Lang::Python, "é = (\n")] {
            for d in check(l, t) {
                assert!(d.end <= t.len() && d.start < d.end);
                assert!(t.is_char_boundary(d.start) && t.is_char_boundary(d.end));
                assert!(!t[d.start..d.end].contains('\n'));
            }
        }
    }
}
