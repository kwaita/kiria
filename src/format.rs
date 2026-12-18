//! "Format Document": small, safe re-indenters. They never reorder or rewrite
//! content, only whitespace.

use crate::highlight::Lang;

/// Formatted text, or `None` when the language has nothing to do / the text is
/// not valid enough to format safely. `unit` is one indent level ("    ", "\t").
pub fn format(lang: Lang, text: &str, unit: &str) -> Option<String> {
    let out = match lang {
        Lang::Json => json(text, unit)?,
        Lang::Css => braces(text, unit),
        Lang::Html => html(text, unit),
        _ => tidy(text),
    };
    (out != text).then_some(out)
}

/// Trailing whitespace off, one final newline.
fn tidy(text: &str) -> String {
    let mut out: String = text.split('\n').map(|l| l.trim_end_matches([' ', '\t', '\r'])).collect::<Vec<_>>().join("\n");
    while out.ends_with("\n\n") {
        out.pop();
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Re-indents JSON token by token, keeping key order and number text as written.
fn json(text: &str, unit: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(text).ok()?;
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0usize;
    let mut i = 0;
    let nl = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str(unit);
        }
    };
    while i < b.len() {
        match b[i] {
            b'"' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    if b[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
                out.push_str(&text[i..(j + 1).min(b.len())]);
                i = j + 1;
            }
            b'{' | b'[' => {
                let close = if b[i] == b'{' { b'}' } else { b']' };
                let mut j = i + 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                out.push(b[i] as char);
                if j < b.len() && b[j] == close {
                    out.push(close as char); // empty container stays on one line
                    i = j + 1;
                } else {
                    depth += 1;
                    nl(&mut out, depth);
                    i += 1;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                nl(&mut out, depth);
                out.push(b[i] as char);
                i += 1;
            }
            b',' => {
                out.push(',');
                nl(&mut out, depth);
                i += 1;
            }
            b':' => {
                out.push_str(": ");
                i += 1;
            }
            c if c.is_ascii_whitespace() => i += 1,
            _ => {
                let mut j = i;
                while j < b.len() && !matches!(b[j], b',' | b'}' | b']' | b':') && !b[j].is_ascii_whitespace() {
                    j += 1;
                }
                out.push_str(&text[i..j]);
                i = j;
            }
        }
    }
    out.push('\n');
    Some(out)
}

/// Indents by `{` / `}` nesting (CSS, and anything brace-structured).
fn braces(text: &str, unit: &str) -> String {
    let mut depth = 0usize;
    let mut in_comment = false;
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            out.push(String::new());
            continue;
        }
        if in_comment {
            out.push(format!("{}{}", unit.repeat(depth), line));
            if line.contains("*/") {
                in_comment = false;
            }
            continue;
        }
        let closes = line.starts_with('}');
        if closes {
            depth = depth.saturating_sub(1);
        }
        out.push(format!("{}{}", unit.repeat(depth), line));
        let code = line.split("/*").next().unwrap_or(line);
        let opens = code.matches('{').count();
        let shut = code.matches('}').count() - usize::from(closes);
        depth = (depth + opens).saturating_sub(shut);
        if line.contains("/*") && !line.contains("*/") {
            in_comment = true;
        }
    }
    tidy(&out.join("\n"))
}

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

/// Indents HTML by element nesting; <pre>, <textarea>, <script> and <style> bodies are left alone.
fn html(text: &str, unit: &str) -> String {
    let mut depth = 0usize;
    let mut raw_until: Option<String> = None;
    let mut out = Vec::new();
    for raw in text.lines() {
        if let Some(end) = &raw_until {
            out.push(raw.trim_end().to_string());
            if raw.to_ascii_lowercase().contains(end.as_str()) {
                raw_until = None;
                depth = depth.saturating_sub(1); // the raw element's own level
            }
            continue;
        }
        let line = raw.trim();
        if line.is_empty() {
            out.push(String::new());
            continue;
        }
        // Net nesting change of this line.
        let (mut opens, mut closes) = (0usize, 0usize);
        let mut starts_with_close = false;
        let mut first = true;
        let lower = line.to_ascii_lowercase();
        let mut rest = lower.as_str();
        while let Some(p) = rest.find('<') {
            let tag = &rest[p + 1..];
            let end = tag.find('>').unwrap_or(tag.len());
            let inner = &tag[..end];
            if let Some(c) = inner.strip_prefix('/') {
                closes += 1;
                if first && p == 0 {
                    starts_with_close = true;
                }
                let _ = c;
            } else if !inner.starts_with(['!', '?']) && !inner.ends_with('/') {
                let name: String = inner.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
                if !name.is_empty() && !VOID.contains(&name.as_str()) {
                    opens += 1;
                    if matches!(name.as_str(), "pre" | "textarea" | "script" | "style") && !lower.contains(&format!("</{name}")) {
                        raw_until = Some(format!("</{name}"));
                    }
                }
            }
            first = false;
            rest = &tag[end..];
        }
        let this = if starts_with_close { depth.saturating_sub(1) } else { depth };
        out.push(format!("{}{}", unit.repeat(this), line));
        depth = (depth + opens).saturating_sub(closes);
    }
    tidy(&out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_keeps_order_and_numbers() {
        let f = format(Lang::Json, r#"{"b":1.50,"a":[1,2,{"x":null}],"e":{},"s":"a,b:{c}"}"#, "  ").unwrap();
        assert_eq!(
            f,
            "{\n  \"b\": 1.50,\n  \"a\": [\n    1,\n    2,\n    {\n      \"x\": null\n    }\n  ],\n  \"e\": {},\n  \"s\": \"a,b:{c}\"\n}\n"
        );
        assert!(format(Lang::Json, "{not json", "  ").is_none(), "invalid JSON is left alone");
        assert!(format(Lang::Json, &f, "  ").is_none(), "already formatted");
    }

    #[test]
    fn css_and_html_reindent() {
        let css = "a{\ncolor:red;\n  b{x:y}\n}\n/* c */\n.d {\n}\n";
        assert_eq!(format(Lang::Css, css, "  ").unwrap(), "a{\n  color:red;\n  b{x:y}\n}\n/* c */\n.d {\n}\n");
        let h = "<div>\n<ul>\n<li>a</li>\n<br>\n</ul>\n<pre>\n  keep\n</pre>\n</div>\n";
        assert_eq!(
            format(Lang::Html, h, "  ").unwrap(),
            "<div>\n  <ul>\n    <li>a</li>\n    <br>\n  </ul>\n  <pre>\n  keep\n</pre>\n</div>\n"
        );
    }

    #[test]
    fn other_languages_get_whitespace_cleanup() {
        assert_eq!(format(Lang::Python, "x = 1   \n\n\n", "    ").unwrap(), "x = 1\n");
        assert!(format(Lang::Python, "x = 1\n", "    ").is_none());
    }
}
