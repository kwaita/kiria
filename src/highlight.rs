//! Small hand-written lexers for syntax highlighting:
//! HTML (with embedded CSS and JS), Python, CSS, JavaScript and JSON.

use std::path::Path;
use std::sync::Arc;

use eframe::egui::{
    self,
    ecolor::Hsva,
    text::{LayoutJob, TextFormat},
    Color32, FontId,
};
use egui_material3::ColorRole;

use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Lang {
    None,
    Html,
    Python,
    Css,
    Js,
    Json,
    Markdown,
}

impl Lang {
    pub fn from_path(path: Option<&Path>) -> Lang {
        let ext = path
            .and_then(|p| p.extension())
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "html" | "htm" | "xhtml" => Lang::Html,
            "py" | "pyw" | "pyi" => Lang::Python,
            "css" => Lang::Css,
            "js" | "mjs" | "cjs" | "jsx" => Lang::Js,
            "json" | "jsonc" | "webmanifest" => Lang::Json,
            "md" | "markdown" | "mdown" | "mkd" | "mdx" => Lang::Markdown,
            _ => Lang::None,
        }
    }

    /// The language named by a fenced code block's info string.
    pub fn from_tag(tag: &str) -> Lang {
        match tag.trim().trim_start_matches('{').trim_start_matches('.').to_lowercase().as_str() {
            "html" | "xml" | "htm" | "svg" => Lang::Html,
            "py" | "python" => Lang::Python,
            "css" => Lang::Css,
            "js" | "javascript" | "jsx" | "mjs" | "ts" | "typescript" | "tsx" => Lang::Js,
            "json" | "jsonc" => Lang::Json,
            "md" | "markdown" => Lang::Markdown,
            _ => Lang::None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Lang::None => "Plain Text",
            Lang::Html => "HTML",
            Lang::Python => "Python",
            Lang::Css => "CSS",
            Lang::Js => "JavaScript",
            Lang::Json => "JSON",
            Lang::Markdown => "Markdown",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Plain,
    Keyword,
    String,
    Number,
    Comment,
    Function,
    Type,
    Attr,
    Punct,
    Constant,
    /// Markdown: heading lines.
    Heading,
    /// Markdown: **bold**.
    Strong,
    /// Markdown: *italic* (drawn slanted).
    Emph,
    /// Markdown: link text and bare URLs.
    Link,
}

#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

pub fn tokenize(lang: Lang, text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    lex_into(lang, text, 0, &mut out);
    out
}

/// Lexes `text` (which starts at byte `base` of the whole document).
fn lex_into(lang: Lang, text: &str, base: usize, out: &mut Vec<Span>) {
    match lang {
        Lang::None => {}
        Lang::Html => lex_html(text, base, out),
        Lang::Python => lex_python(text, base, out),
        Lang::Css => lex_css(text, base, out),
        Lang::Js => lex_js(text, base, out),
        Lang::Json => lex_json(text, base, out),
        Lang::Markdown => lex_markdown(text, base, out),
    }
}

// ------------------------------------------------------------------- helpers

fn push(out: &mut Vec<Span>, base: usize, a: usize, b: usize, kind: Kind) {
    if a < b {
        out.push(Span {
            start: base + a,
            end: base + b,
            kind,
        });
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$' || b >= 0x80
}

fn is_ident(b: u8) -> bool {
    is_ident_start(b) || b.is_ascii_digit()
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    i
}

fn skip_ws_nl(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn line_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i] != b'\n' {
        i += 1;
    }
    i
}

/// End (exclusive) of a quoted string starting at `i`. `multiline` strings
/// may contain newlines; others stop at the end of the line.
fn string_end(b: &[u8], i: usize, multiline: bool) -> usize {
    let q = b[i];
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            c if c == q => return j + 1,
            b'\n' if !multiline => return j,
            _ => j += 1,
        }
    }
    b.len()
}

fn number_end(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
        // Stop before a method call or range such as `1..2` / `1.foo`.
        if b[i] == b'.' && !(i + 1 < b.len() && b[i + 1].is_ascii_digit()) {
            break;
        }
        i += 1;
    }
    i
}

fn find_ci(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len())
        .find(|&i| hay[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

fn find_bytes(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if hay.len() < needle.len() || from > hay.len() - needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

// ---------------------------------------------------------------------- JSON

fn lex_json(s: &str, base: usize, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            b'"' => {
                let end = string_end(b, i, false);
                let after = skip_ws(b, end);
                let kind = if after < b.len() && b[after] == b':' {
                    Kind::Attr
                } else {
                    Kind::String
                };
                push(out, base, i, end, kind);
                i = end;
            }
            b'-' | b'0'..=b'9' => {
                let mut j = i + 1;
                while j < b.len()
                    && (b[j].is_ascii_digit() || matches!(b[j], b'.' | b'e' | b'E' | b'+' | b'-'))
                {
                    j += 1;
                }
                push(out, base, i, j, Kind::Number);
                i = j;
            }
            b'{' | b'}' | b'[' | b']' | b',' | b':' => {
                push(out, base, i, i + 1, Kind::Punct);
                i += 1;
            }
            c if is_ident_start(c) => {
                let mut j = i + 1;
                while j < b.len() && is_ident(b[j]) {
                    j += 1;
                }
                if matches!(&s[i..j], "true" | "false" | "null") {
                    push(out, base, i, j, Kind::Constant);
                }
                i = j;
            }
            _ => i += 1,
        }
    }
}

// -------------------------------------------------------------------- Python

const PY_KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield", "match",
    "case",
];

fn lex_python(s: &str, base: usize, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    let mut i = 0;
    let mut prev_word = "";
    while i < b.len() {
        let c = b[i];
        match c {
            b'#' => {
                let e = line_end(b, i);
                push(out, base, i, e, Kind::Comment);
                i = e;
            }
            b'"' | b'\'' => {
                i = python_string(b, i, i, base, out);
                prev_word = "";
            }
            b'@' if b[..i].iter().rev().take_while(|x| **x != b'\n').all(|x| *x == b' ' || *x == b'\t') => {
                let mut j = i + 1;
                while j < b.len() && (is_ident(b[j]) || b[j] == b'.') {
                    j += 1;
                }
                push(out, base, i, j, Kind::Attr);
                i = j;
            }
            b'0'..=b'9' => {
                let e = number_end(b, i);
                push(out, base, i, e, Kind::Number);
                i = e;
            }
            c if is_ident_start(c) => {
                let mut j = i + 1;
                while j < b.len() && is_ident(b[j]) {
                    j += 1;
                }
                let word = &s[i..j];
                // String prefixes: r"..", f'..', rb"..", etc.
                if word.len() <= 2
                    && word.bytes().all(|x| b"rRbBuUfF".contains(&x))
                    && j < b.len()
                    && (b[j] == b'"' || b[j] == b'\'')
                {
                    i = python_string(b, j, i, base, out);
                    prev_word = "";
                    continue;
                }
                let next = skip_ws(b, j);
                let kind = if PY_KEYWORDS.contains(&word) {
                    Kind::Keyword
                } else if matches!(word, "True" | "False" | "None") {
                    Kind::Constant
                } else if prev_word == "def" {
                    Kind::Function
                } else if prev_word == "class" {
                    Kind::Type
                } else if next < b.len() && b[next] == b'(' {
                    if word.as_bytes()[0].is_ascii_uppercase() {
                        Kind::Type
                    } else {
                        Kind::Function
                    }
                } else if word.as_bytes()[0].is_ascii_uppercase() && word.len() > 1 {
                    Kind::Type
                } else {
                    Kind::Plain
                };
                push(out, base, i, j, kind);
                prev_word = word;
                i = j;
            }
            _ => i += 1,
        }
    }
}

/// Lexes a (possibly triple-quoted) string whose quote is at `q`, starting
/// at `start` (which includes a prefix). Returns the index after it.
fn python_string(b: &[u8], q: usize, start: usize, base: usize, out: &mut Vec<Span>) -> usize {
    let quote = b[q];
    let triple = q + 2 < b.len() && b[q + 1] == quote && b[q + 2] == quote;
    let end = if triple {
        let mut j = q + 3;
        let mut found = b.len();
        while j < b.len() {
            if b[j] == b'\\' {
                j += 2;
                continue;
            }
            if b[j] == quote && j + 2 < b.len() && b[j + 1] == quote && b[j + 2] == quote {
                found = j + 3;
                break;
            }
            j += 1;
        }
        found
    } else {
        string_end(b, q, false)
    };
    push(out, base, start, end.min(b.len()), Kind::String);
    end.min(b.len())
}

// ---------------------------------------------------------------- JavaScript

const JS_KEYWORDS: &[&str] = &[
    "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger",
    "default", "delete", "do", "else", "export", "extends", "finally", "for", "function", "if",
    "import", "in", "instanceof", "let", "new", "of", "return", "static", "super", "switch",
    "this", "throw", "try", "typeof", "var", "void", "while", "with", "yield",
];

fn lex_js(s: &str, base: usize, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    let mut i = 0;
    let mut prev_word = "";
    while i < b.len() {
        let c = b[i];
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            let e = line_end(b, i);
            push(out, base, i, e, Kind::Comment);
            i = e;
        } else if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let e = find_bytes(b, b"*/", i + 2).map(|x| x + 2).unwrap_or(b.len());
            push(out, base, i, e, Kind::Comment);
            i = e;
        } else if c == b'"' || c == b'\'' {
            let e = string_end(b, i, false);
            push(out, base, i, e, Kind::String);
            i = e;
            prev_word = "";
        } else if c == b'`' {
            let e = string_end(b, i, true);
            push(out, base, i, e, Kind::String);
            i = e;
            prev_word = "";
        } else if c.is_ascii_digit() {
            let e = number_end(b, i);
            push(out, base, i, e, Kind::Number);
            i = e;
        } else if is_ident_start(c) {
            let mut j = i + 1;
            while j < b.len() && is_ident(b[j]) {
                j += 1;
            }
            let word = &s[i..j];
            let next = skip_ws(b, j);
            let kind = if JS_KEYWORDS.contains(&word) {
                Kind::Keyword
            } else if matches!(word, "true" | "false" | "null" | "undefined" | "NaN" | "Infinity") {
                Kind::Constant
            } else if prev_word == "function" {
                Kind::Function
            } else if prev_word == "class" {
                Kind::Type
            } else if next < b.len() && b[next] == b'(' {
                Kind::Function
            } else if word.as_bytes()[0].is_ascii_uppercase() && word.len() > 1 {
                Kind::Type
            } else {
                Kind::Plain
            };
            push(out, base, i, j, kind);
            prev_word = word;
            i = j;
        } else {
            i += 1;
        }
    }
}

// ----------------------------------------------------------------------- CSS

#[derive(Clone, Copy, PartialEq)]
enum Block {
    Group,
    Decl,
}

fn is_css_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b >= 0x80
}

fn lex_css(s: &str, base: usize, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    let mut i = 0;
    let mut stack: Vec<Block> = Vec::new();
    let mut expecting_prop = true;
    let mut at_name: Option<String> = None;

    while i < b.len() {
        let c = b[i];
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let e = find_bytes(b, b"*/", i + 2).map(|x| x + 2).unwrap_or(b.len());
            push(out, base, i, e, Kind::Comment);
            i = e;
            continue;
        }
        if c == b'"' || c == b'\'' {
            let e = string_end(b, i, false);
            push(out, base, i, e, Kind::String);
            i = e;
            continue;
        }

        let in_decl = stack.last() == Some(&Block::Decl);
        if in_decl && expecting_prop {
            match c {
                b'}' => {
                    stack.pop();
                    expecting_prop = true;
                    i += 1;
                }
                b'{' => {
                    stack.push(Block::Decl);
                    i += 1;
                }
                c if is_css_ident(c) => {
                    let mut j = i + 1;
                    while j < b.len() && is_css_ident(b[j]) {
                        j += 1;
                    }
                    let after = skip_ws_nl(b, j);
                    if after < b.len() && b[after] == b':' {
                        push(out, base, i, j, Kind::Attr);
                        expecting_prop = false;
                        i = after + 1;
                    } else {
                        i = j;
                    }
                }
                _ => i += 1,
            }
        } else if in_decl {
            // Inside a value.
            match c {
                b';' => {
                    expecting_prop = true;
                    i += 1;
                }
                b'}' => {
                    stack.pop();
                    expecting_prop = true;
                    i += 1;
                }
                b'#' => {
                    let mut j = i + 1;
                    while j < b.len() && b[j].is_ascii_hexdigit() {
                        j += 1;
                    }
                    push(out, base, i, j, Kind::Number);
                    i = j.max(i + 1);
                }
                b'!' => {
                    let mut j = i + 1;
                    while j < b.len() && b[j].is_ascii_alphabetic() {
                        j += 1;
                    }
                    push(out, base, i, j, Kind::Keyword);
                    i = j;
                }
                b'0'..=b'9' | b'.' | b'-' | b'+'
                    if c.is_ascii_digit()
                        || (i + 1 < b.len()
                            && (b[i + 1].is_ascii_digit() || (b[i + 1] == b'.' && c != b'.'))) =>
                {
                    let mut j = i + 1;
                    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'%') {
                        j += 1;
                    }
                    push(out, base, i, j, Kind::Number);
                    i = j;
                }
                c if is_css_ident(c) => {
                    let mut j = i + 1;
                    while j < b.len() && is_css_ident(b[j]) {
                        j += 1;
                    }
                    if j < b.len() && b[j] == b'(' {
                        push(out, base, i, j, Kind::Function);
                    }
                    i = j;
                }
                _ => i += 1,
            }
        } else {
            // Selector or at-rule prelude (top level or inside a group).
            match c {
                b'@' => {
                    let mut j = i + 1;
                    while j < b.len() && is_css_ident(b[j]) {
                        j += 1;
                    }
                    push(out, base, i, j, Kind::Keyword);
                    at_name = Some(s[i + 1..j].to_ascii_lowercase());
                    i = j;
                }
                b'{' => {
                    let group = at_name.as_deref().is_some_and(|n| {
                        n.ends_with("media")
                            || n.ends_with("supports")
                            || n.ends_with("layer")
                            || n.ends_with("container")
                            || n.ends_with("keyframes")
                            || n.ends_with("document")
                    });
                    stack.push(if group { Block::Group } else { Block::Decl });
                    at_name = None;
                    expecting_prop = true;
                    i += 1;
                }
                b'}' => {
                    stack.pop();
                    i += 1;
                }
                b';' => {
                    at_name = None;
                    i += 1;
                }
                b'.' | b'#' if i + 1 < b.len() && is_css_ident(b[i + 1]) => {
                    let mut j = i + 1;
                    while j < b.len() && is_css_ident(b[j]) {
                        j += 1;
                    }
                    push(out, base, i, j, Kind::Function);
                    i = j;
                }
                b':' if i + 1 < b.len() && (is_css_ident(b[i + 1]) || b[i + 1] == b':') => {
                    let mut j = i + 1;
                    while j < b.len() && (is_css_ident(b[j]) || b[j] == b':') {
                        j += 1;
                    }
                    push(out, base, i, j, Kind::Keyword);
                    i = j;
                }
                b'[' => {
                    let e = find_bytes(b, b"]", i).map(|x| x + 1).unwrap_or(b.len());
                    push(out, base, i, e, Kind::Attr);
                    i = e;
                }
                b'0'..=b'9' if at_name.is_some() => {
                    let mut j = i + 1;
                    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.') {
                        j += 1;
                    }
                    push(out, base, i, j, Kind::Number);
                    i = j;
                }
                c if is_css_ident(c) && at_name.is_none() => {
                    let mut j = i + 1;
                    while j < b.len() && is_css_ident(b[j]) {
                        j += 1;
                    }
                    push(out, base, i, j, Kind::Type);
                    i = j;
                }
                _ => i += 1,
            }
        }
    }
}

// ---------------------------------------------------------------------- HTML

fn lex_html(s: &str, base: usize, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'<' && b[i..].starts_with(b"<!--") {
            let e = find_bytes(b, b"-->", i + 4).map(|x| x + 3).unwrap_or(b.len());
            push(out, base, i, e, Kind::Comment);
            i = e;
        } else if c == b'<' && i + 1 < b.len() && b[i + 1] == b'!' {
            let e = find_bytes(b, b">", i).map(|x| x + 1).unwrap_or(b.len());
            push(out, base, i, e, Kind::Keyword);
            i = e;
        } else if c == b'<'
            && i + 1 < b.len()
            && (b[i + 1].is_ascii_alphabetic() || (b[i + 1] == b'/' && i + 2 < b.len() && b[i + 2].is_ascii_alphabetic()))
        {
            let closing = b[i + 1] == b'/';
            let open_end = if closing { i + 2 } else { i + 1 };
            push(out, base, i, open_end, Kind::Punct);
            let mut j = open_end;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'-' | b'_' | b':' | b'.')) {
                j += 1;
            }
            let tag = s[open_end..j].to_ascii_lowercase();
            push(out, base, open_end, j, Kind::Type);
            i = j;

            // Attributes up to the closing '>'.
            let mut self_closing = false;
            while i < b.len() {
                let c = b[i];
                if c == b'>' {
                    push(out, base, i, i + 1, Kind::Punct);
                    i += 1;
                    break;
                } else if c == b'/' && i + 1 < b.len() && b[i + 1] == b'>' {
                    push(out, base, i, i + 2, Kind::Punct);
                    self_closing = true;
                    i += 2;
                    break;
                } else if c.is_ascii_whitespace() {
                    i += 1;
                } else if c == b'=' {
                    push(out, base, i, i + 1, Kind::Punct);
                    i += 1;
                    i = skip_ws_nl(b, i);
                    if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                        let e = string_end(b, i, true);
                        push(out, base, i, e, Kind::String);
                        i = e;
                    } else {
                        let mut e = i;
                        while e < b.len() && !b[e].is_ascii_whitespace() && b[e] != b'>' {
                            e += 1;
                        }
                        push(out, base, i, e, Kind::String);
                        i = e.max(i + 1).min(b.len());
                    }
                } else {
                    let mut e = i;
                    while e < b.len()
                        && !b[e].is_ascii_whitespace()
                        && !matches!(b[e], b'=' | b'>' | b'/' | b'"' | b'\'')
                    {
                        e += 1;
                    }
                    if e == i {
                        e = i + 1;
                    }
                    push(out, base, i, e, Kind::Attr);
                    i = e;
                }
            }

            // Embedded languages.
            if !closing && !self_closing && (tag == "script" || tag == "style") {
                let needle: &[u8] = if tag == "script" { b"</script" } else { b"</style" };
                let end = find_ci(b, needle, i).unwrap_or(b.len());
                let inner = &s[i..end];
                if tag == "script" {
                    lex_js(inner, base + i, out);
                } else {
                    lex_css(inner, base + i, out);
                }
                i = end;
            }
        } else if c == b'&' {
            let mut j = i + 1;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'#') {
                j += 1;
            }
            if j < b.len() && b[j] == b';' && j > i + 1 {
                push(out, base, i, j + 1, Kind::Constant);
                i = j + 1;
            } else {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
}

// ------------------------------------------------------------------ Markdown

fn md_gap(out: &mut Vec<Span>, base: usize, from: usize, to: usize, ctx: Kind) {
    if ctx != Kind::Plain {
        push(out, base, from, to, ctx);
    }
}

fn is_md_rule(t: &str) -> bool {
    let t = t.trim();
    let Some(first) = t.bytes().next() else { return false };
    matches!(first, b'-' | b'*' | b'_')
        && t.bytes().filter(|c| *c == first).count() >= 3
        && t.bytes().all(|c| c == first || c == b' ')
}

fn is_table_separator(t: &str) -> bool {
    t.contains('|') && t.contains('-') && t.bytes().all(|c| matches!(c, b'|' | b'-' | b':' | b' '))
}

/// Matching closer of the bracket at `open` (`[`..`]` or `(`..`)`), within `end`.
fn md_match(b: &[u8], open: usize, end: usize) -> Option<usize> {
    let (o, c) = (b[open], if b[open] == b'[' { b']' } else { b')' });
    let mut depth = 0;
    let mut j = open;
    while j < end {
        match b[j] {
            b'\\' => j += 1,
            x if x == o => depth += 1,
            x if x == c => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// Inline Markdown between `start` and `end`. Returns the position it stopped
/// at, which is past `end` when an HTML comment runs on over several lines.
#[allow(clippy::too_many_arguments)]
fn md_inline(
    s: &str,
    b: &[u8],
    start: usize,
    end: usize,
    base: usize,
    out: &mut Vec<Span>,
    ctx: Kind,
    table: bool,
) -> usize {
    let mut j = start;
    let mut plain = start;
    while j < end {
        let c = b[j];
        match c {
            b'\\' => j += 2,
            b'`' => {
                let n = b[j..end].iter().take_while(|x| **x == b'`').count();
                let mut p = j + n;
                let mut close = None;
                while p < end {
                    if b[p] == b'`' {
                        let m = b[p..end].iter().take_while(|x| **x == b'`').count();
                        if m == n {
                            close = Some(p + m);
                            break;
                        }
                        p += m;
                    } else {
                        p += 1;
                    }
                }
                match close {
                    Some(e) => {
                        md_gap(out, base, plain, j, ctx);
                        push(out, base, j, e, Kind::String);
                        j = e;
                        plain = e;
                    }
                    None => j += n,
                }
            }
            b'<' => {
                if b[j..].starts_with(b"<!--") {
                    let e = find_bytes(b, b"-->", j + 4).map(|x| x + 3).unwrap_or(b.len());
                    md_gap(out, base, plain, j, ctx);
                    push(out, base, j, e, Kind::Comment);
                    if e > end {
                        return e;
                    }
                    j = e;
                    plain = e;
                } else if j + 1 < end && (b[j + 1].is_ascii_alphabetic() || b[j + 1] == b'/') {
                    match b[j..end].iter().position(|x| *x == b'>') {
                        Some(k) => {
                            let e = j + k + 1;
                            let inner = &s[j + 1..e - 1];
                            md_gap(out, base, plain, j, ctx);
                            if !inner.contains(' ') && (inner.contains("://") || inner.contains('@')) {
                                push(out, base, j, e, Kind::Link);
                            } else {
                                lex_html(&s[j..e], base + j, out);
                            }
                            j = e;
                            plain = e;
                        }
                        None => j += 1,
                    }
                } else {
                    j += 1;
                }
            }
            b'!' | b'[' => {
                let image = c == b'!' && j + 1 < end && b[j + 1] == b'[';
                let open = if image { j + 1 } else { j };
                if b[open] != b'[' {
                    j += 1;
                    continue;
                }
                let Some(close) = md_match(b, open, end) else {
                    j += 1;
                    continue;
                };
                let after = close + 1;
                let (tail_end, tail_kind) = if after < end && b[after] == b'(' {
                    (md_match(b, after, end), Kind::Attr)
                } else if after < end && b[after] == b'[' {
                    (md_match(b, after, end), Kind::Type)
                } else {
                    (None, Kind::Plain)
                };
                let Some(te) = tail_end else {
                    j += 1;
                    continue;
                };
                md_gap(out, base, plain, j, ctx);
                if image {
                    push(out, base, j, j + 1, Kind::Punct);
                }
                push(out, base, open, open + 1, Kind::Punct);
                md_inline(s, b, open + 1, close, base, out, Kind::Link, false);
                push(out, base, close, close + 1, Kind::Punct);
                push(out, base, after, after + 1, Kind::Punct);
                // Destination, then an optional "title".
                let inner = &s[after + 1..te];
                let lead = inner.len() - inner.trim_start().len();
                let dest_len = inner[lead..].find(char::is_whitespace).unwrap_or(inner.len() - lead);
                push(out, base, after + 1 + lead, after + 1 + lead + dest_len, tail_kind);
                let rest = after + 1 + lead + dest_len;
                if rest < te {
                    push(out, base, rest, te, Kind::String);
                }
                push(out, base, te, te + 1, Kind::Punct);
                j = te + 1;
                plain = j;
            }
            b'*' | b'_' => {
                let n = b[j..end].iter().take_while(|x| **x == c).count();
                let k = j + n;
                let prev = s[..j].chars().next_back();
                let opens = n <= 3
                    && k < end
                    && !b[k].is_ascii_whitespace()
                    && !(c == b'_' && prev.is_some_and(char::is_alphanumeric));
                if !opens {
                    j = k;
                    continue;
                }
                let mut p = k;
                let mut close = None;
                while p < end {
                    match b[p] {
                        b'\\' => p += 2,
                        b'`' => {
                            // Skip over inline code.
                            let m = b[p..end].iter().take_while(|x| **x == b'`').count();
                            p = find_bytes(&b[..end], &b[p..p + m], p + m).map(|x| x + m).unwrap_or(p + m);
                        }
                        x if x == c => {
                            let m = b[p..end].iter().take_while(|y| **y == c).count();
                            let before_ok = !b[p - 1].is_ascii_whitespace();
                            let after_ch = s[p + m..].chars().next();
                            let after_ok = c != b'_' || !after_ch.is_some_and(char::is_alphanumeric);
                            if m >= n && before_ok && after_ok {
                                close = Some(p);
                                break;
                            }
                            p += m;
                        }
                        _ => p += 1,
                    }
                }
                match close {
                    Some(p) => {
                        md_gap(out, base, plain, j, ctx);
                        push(out, base, j, k, Kind::Punct);
                        let inner = if n >= 2 { Kind::Strong } else { Kind::Emph };
                        md_inline(s, b, k, p, base, out, inner, false);
                        push(out, base, p, p + n, Kind::Punct);
                        j = p + n;
                        plain = j;
                    }
                    None => j = k,
                }
            }
            b'~' if j + 1 < end && b[j + 1] == b'~' => {
                match find_bytes(&b[..end], b"~~", j + 2) {
                    Some(p) if p > j + 2 => {
                        md_gap(out, base, plain, j, ctx);
                        push(out, base, j, j + 2, Kind::Punct);
                        md_inline(s, b, j + 2, p, base, out, Kind::Comment, false);
                        push(out, base, p, p + 2, Kind::Punct);
                        j = p + 2;
                        plain = j;
                    }
                    _ => j += 2,
                }
            }
            b'h' if (b[j..end].starts_with(b"http://") || b[j..end].starts_with(b"https://"))
                && !s[..j].chars().next_back().is_some_and(char::is_alphanumeric) =>
            {
                let mut e = j;
                while e < end && !b[e].is_ascii_whitespace() && !matches!(b[e], b')' | b'>' | b'<' | b'"') {
                    e += 1;
                }
                md_gap(out, base, plain, j, ctx);
                push(out, base, j, e, Kind::Link);
                j = e;
                plain = e;
            }
            b'&' => {
                let mut e = j + 1;
                while e < end && (b[e].is_ascii_alphanumeric() || b[e] == b'#') {
                    e += 1;
                }
                if e < end && b[e] == b';' && e > j + 1 {
                    md_gap(out, base, plain, j, ctx);
                    push(out, base, j, e + 1, Kind::Constant);
                    j = e + 1;
                    plain = j;
                } else {
                    j += 1;
                }
            }
            b'|' if table => {
                md_gap(out, base, plain, j, ctx);
                push(out, base, j, j + 1, Kind::Punct);
                j += 1;
                plain = j;
            }
            _ => j += 1,
        }
    }
    let stop = j.min(end);
    md_gap(out, base, plain, stop, ctx);
    j
}

fn lex_markdown(s: &str, base: usize, out: &mut Vec<Span>) {
    let b = s.as_bytes();
    let mut i = 0usize;

    // YAML front matter.
    if s.starts_with("---\n") {
        let mut p = 4;
        let mut close = None;
        while p < b.len() {
            let e = line_end(b, p);
            if matches!(&s[p..e], "---" | "...") {
                close = Some((p, e));
                break;
            }
            p = e + 1;
        }
        if let Some((cs, ce)) = close {
            push(out, base, 0, 3, Kind::Punct);
            let mut p = 4;
            while p < cs {
                let e = line_end(b, p);
                let line = &s[p..e];
                if let Some(colon) = line.find(':') {
                    let key = &line[..colon];
                    if !key.is_empty() && key.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b' ')) {
                        push(out, base, p, p + colon, Kind::Attr);
                        push(out, base, p + colon, p + colon + 1, Kind::Punct);
                    }
                }
                p = e + 1;
            }
            push(out, base, cs, ce, Kind::Punct);
            i = (ce + 1).min(b.len());
        }
    }

    while i < b.len() {
        let le = line_end(b, i);
        let line = &s[i..le];
        let indent = line.len() - line.trim_start_matches(' ').len();
        let t = &line[indent..];
        let ts = i + indent; // start of `t` in `s`

        // Fenced code block: the body is lexed in its own language.
        if indent < 4 && (t.starts_with("```") || t.starts_with("~~~")) {
            let m = t.as_bytes()[0];
            let n = t.bytes().take_while(|x| *x == m).count();
            if !(m == b'`' && t[n..].contains('`')) {
                push(out, base, ts, ts + n, Kind::Punct);
                let info = t[n..].trim();
                if !info.is_empty() {
                    let off = ts + n + (t[n..].len() - t[n..].trim_start().len());
                    push(out, base, off, off + info.len(), Kind::Type);
                }
                let content_start = (le + 1).min(b.len());
                let mut p = content_start;
                let mut close = None;
                while p < b.len() {
                    let e = line_end(b, p);
                    let l = &s[p..e];
                    let ind = l.len() - l.trim_start_matches(' ').len();
                    let tt = &l[ind..];
                    if ind < 4
                        && tt.as_bytes().first() == Some(&m)
                        && tt.bytes().take_while(|x| *x == m).count() >= n
                        && tt.bytes().all(|x| x == m || x == b' ')
                    {
                        close = Some((p + ind, e));
                        break;
                    }
                    p = e + 1;
                }
                let content_end = close.map(|(cs, _)| cs.saturating_sub(close_indent(s, cs))).unwrap_or(b.len());
                if content_start < content_end {
                    let lang = Lang::from_tag(info.split_whitespace().next().unwrap_or(""));
                    lex_into(lang, &s[content_start..content_end], base + content_start, out);
                }
                match close {
                    Some((cs, ce)) => {
                        push(out, base, cs, ce, Kind::Punct);
                        i = (ce + 1).min(b.len() + 1);
                    }
                    None => i = b.len(),
                }
                continue;
            }
        }

        if indent < 4 && (is_md_rule(t) || is_table_separator(t)) {
            push(out, base, ts, le, Kind::Punct);
            i = le + 1;
            continue;
        }

        let mut text_start = i;
        let mut ctx = Kind::Plain;
        if indent < 4 && t.starts_with('#') {
            let n = t.bytes().take_while(|x| *x == b'#').count();
            if n <= 6 && (t.len() == n || t[n..].starts_with([' ', '\t'])) {
                push(out, base, ts, ts + n, Kind::Heading);
                text_start = ts + n;
                ctx = Kind::Heading;
            }
        } else if indent < 4 && t.starts_with('>') {
            let mut q = ts;
            while q < le && (b[q] == b'>' || b[q] == b' ') {
                if b[q] == b'>' {
                    push(out, base, q, q + 1, Kind::Punct);
                }
                q += 1;
            }
            text_start = q;
        } else if let Some(mlen) = md_list_marker(t) {
            push(out, base, ts, ts + mlen, Kind::Punct);
            text_start = ts + mlen;
            let rest = &s[text_start..le];
            let sp = rest.len() - rest.trim_start().len();
            let rest = &rest[sp..];
            if rest.starts_with("[ ]") || rest.starts_with("[x]") || rest.starts_with("[X]") {
                push(out, base, text_start + sp, text_start + sp + 3, Kind::Constant);
                text_start += sp + 3;
            }
        } else if indent < 4 && t.starts_with('[') {
            // Reference definition: [label]: url "title"
            if let Some(close) = t.find("]:") {
                if !t[1..close].contains(['[', ']']) {
                    push(out, base, ts, ts + 1, Kind::Punct);
                    push(out, base, ts + 1, ts + close, Kind::Link);
                    push(out, base, ts + close, ts + close + 2, Kind::Punct);
                    let rest = &t[close + 2..];
                    let lead = rest.len() - rest.trim_start().len();
                    let url_len = rest[lead..].find(char::is_whitespace).unwrap_or(rest.len() - lead);
                    let us = ts + close + 2 + lead;
                    push(out, base, us, us + url_len, Kind::Attr);
                    text_start = us + url_len;
                }
            }
        }

        let table = t.starts_with('|') || (t.ends_with('|') && t.len() > 1);
        let mut cur = text_start;
        let mut line_stop = le;
        loop {
            let stop = md_inline(s, b, cur, line_stop, base, out, ctx, table);
            if stop > line_stop {
                // A comment ran past the end of the line: finish the line it ends on.
                cur = stop.min(b.len());
                line_stop = line_end(b, cur);
                if cur >= b.len() {
                    break;
                }
            } else {
                break;
            }
        }
        i = line_stop + 1;
    }
}

/// Spaces in front of the closing fence that starts at `cs`.
fn close_indent(s: &str, cs: usize) -> usize {
    let ls = s[..cs].rfind('\n').map(|x| x + 1).unwrap_or(0);
    cs - ls
}

/// Length of a list marker (`- `, `* `, `+ `, `1. `, `2) `), with its leading spaces.
fn md_list_marker(t: &str) -> Option<usize> {
    let b = t.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'-' | b'*' | b'+')) {
        i = 1;
    } else {
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == 0 || i > 9 || !matches!(b.get(i), Some(b'.' | b')')) {
            return None;
        }
        i += 1;
    }
    matches!(b.get(i), Some(b' ' | b'\t')).then_some(i)
}

// -------------------------------------------------------------------- colours

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Palette {
    pub plain: Color32,
    pub keyword: Color32,
    pub string: Color32,
    pub number: Color32,
    pub comment: Color32,
    pub function: Color32,
    pub ty: Color32,
    pub attr: Color32,
    pub punct: Color32,
    pub constant: Color32,
    pub heading: Color32,
    pub strong: Color32,
    pub emph: Color32,
    pub link: Color32,
}

impl Palette {
    /// Token colours follow the hue of the theme's primary colour, so a new
    /// accent colour re-colours the code as well.
    pub fn from_theme(ctx: &egui::Context, dark: bool) -> Self {
        let primary = theme::color(ctx, ColorRole::Primary);
        let h0 = Hsva::from(primary).h;
        let (s, v) = if dark { (0.50, 0.98) } else { (0.85, 0.55) };
        let rot = |deg: f32| -> Color32 {
            Color32::from(Hsva::new((h0 + deg / 360.0).rem_euclid(1.0), s, v, 1.0))
        };
        let muted = theme::color(ctx, ColorRole::OnSurfaceVariant);
        Palette {
            plain: theme::color(ctx, ColorRole::OnSurface),
            keyword: primary,
            string: rot(125.0),
            number: rot(32.0),
            comment: muted.gamma_multiply(0.75),
            function: rot(205.0),
            ty: rot(270.0),
            attr: rot(75.0),
            punct: muted,
            constant: rot(32.0),
            heading: primary,
            strong: rot(32.0),
            emph: rot(270.0),
            link: rot(205.0),
        }
    }

    fn color(&self, k: Kind) -> Color32 {
        match k {
            Kind::Plain => self.plain,
            Kind::Keyword => self.keyword,
            Kind::String => self.string,
            Kind::Number => self.number,
            Kind::Comment => self.comment,
            Kind::Function => self.function,
            Kind::Type => self.ty,
            Kind::Attr => self.attr,
            Kind::Punct => self.punct,
            Kind::Constant => self.constant,
            Kind::Heading => self.heading,
            Kind::Strong => self.strong,
            Kind::Emph => self.emph,
            Kind::Link => self.link,
        }
    }
}

/// Builds the text layout (one coloured section per token).
pub fn build_job(text: &str, lang: Lang, pal: &Palette, font: &FontId, wrap: f32) -> Arc<LayoutJob> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    let fmt = |k: Kind| {
        let mut f = TextFormat::simple(font.clone(), pal.color(k));
        f.italics = k == Kind::Emph;
        f
    };

    if lang == Lang::None || text.is_empty() {
        job.append(text, 0.0, fmt(Kind::Plain));
        return Arc::new(job);
    }

    let spans = tokenize(lang, text);
    let mut at = 0usize;
    for sp in &spans {
        if sp.start < at || sp.end > text.len() || !text.is_char_boundary(sp.start) || !text.is_char_boundary(sp.end) {
            continue;
        }
        if sp.start > at {
            job.append(&text[at..sp.start], 0.0, fmt(Kind::Plain));
        }
        job.append(&text[sp.start..sp.end], 0.0, fmt(sp.kind));
        at = sp.end;
    }
    if at < text.len() {
        job.append(&text[at..], 0.0, fmt(Kind::Plain));
    }
    Arc::new(job)
}

#[cfg(test)]
mod md_tests {
    use super::*;

    fn kinds(text: &str) -> Vec<(String, Kind)> {
        tokenize(Lang::Markdown, text).iter().map(|s| (text[s.start..s.end].to_string(), s.kind)).collect()
    }

    #[test]
    fn headings_emphasis_code_links() {
        let k = kinds("# Title **x**\nsome *it* and `code` [a](http://u \"t\")\n- [x] done\n> quote\n");
        assert!(k.contains(&("#".into(), Kind::Heading)));
        assert!(k.contains(&(" Title ".into(), Kind::Heading)));
        assert!(k.contains(&("x".into(), Kind::Strong)));
        assert!(k.contains(&("it".into(), Kind::Emph)));
        assert!(k.contains(&("`code`".into(), Kind::String)));
        assert!(k.contains(&("a".into(), Kind::Link)));
        assert!(k.contains(&("http://u".into(), Kind::Attr)));
        assert!(k.contains(&("[x]".into(), Kind::Constant)));
    }

    #[test]
    fn fenced_code_uses_its_language_and_spans_are_ordered() {
        let t = "text\n```json\n{\"a\": 1}\n```\nafter *e*\n<!-- c\nmore -->\nend\n";
        let k = kinds(t);
        assert!(k.contains(&("1".into(), Kind::Number)));
        assert!(k.iter().any(|(s, kd)| s.starts_with("<!--") && *kd == Kind::Comment));
        let sp = tokenize(Lang::Markdown, t);
        assert!(sp.windows(2).all(|w| w[0].end <= w[1].start), "spans overlap");
    }

    #[test]
    fn never_panics_on_odd_input() {
        for t in ["", "*", "**a", "[", "[a](", "```", "`a", "_a_b_", "<", "<a", "~~", "![x](y", "---\nk: v", "|a|\n|-|\n"] {
            let sp = tokenize(Lang::Markdown, t);
            assert!(sp.iter().all(|s| s.end <= t.len() && t.is_char_boundary(s.start) && t.is_char_boundary(s.end)));
        }
    }
}
