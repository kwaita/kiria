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
}

#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

pub fn tokenize(lang: Lang, text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    match lang {
        Lang::None => {}
        Lang::Html => lex_html(text, 0, &mut out),
        Lang::Python => lex_python(text, 0, &mut out),
        Lang::Css => lex_css(text, 0, &mut out),
        Lang::Js => lex_js(text, 0, &mut out),
        Lang::Json => lex_json(text, 0, &mut out),
    }
    out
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
        }
    }
}

/// Builds the text layout (one coloured section per token).
pub fn build_job(text: &str, lang: Lang, pal: &Palette, font: &FontId, wrap: f32) -> Arc<LayoutJob> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    let fmt = |k: Kind| TextFormat::simple(font.clone(), pal.color(k));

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
