//! A tiny "outline" of a file: functions, classes, headings... for Go to Symbol.

use crate::highlight::Lang;

#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    pub name: String,
    /// 1-based line number.
    pub line: usize,
    pub icon: &'static str,
}

fn word_after<'a>(line: &'a str, kw: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(kw)?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let rest = rest.trim_start();
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$' || c == '-')).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

pub fn outline(lang: Lang, text: &str) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut in_fence = false;
    let mut in_style = false;
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim_start();
        let n = i + 1;
        let mut add = |name: &str, icon: &'static str| out.push(Symbol { name: name.to_string(), line: n, icon });
        match lang {
            Lang::Rust => {
                let l = line.strip_prefix("pub(crate) ").or_else(|| line.strip_prefix("pub ")).unwrap_or(line);
                let l = l.strip_prefix("async ").or_else(|| l.strip_prefix("unsafe ")).unwrap_or(l);
                if let Some(w) = word_after(l, "fn") {
                    add(w, "function");
                } else if let Some(w) = word_after(l, "struct").or_else(|| word_after(l, "enum")).or_else(|| word_after(l, "trait")) {
                    add(w, "data_object");
                } else if let Some(w) = word_after(l, "mod") {
                    add(w, "folder");
                } else if l.starts_with("impl") && l.len() > 5 {
                    add(l.trim_end_matches(['{', ' ']), "extension");
                }
            }
            Lang::Python => {
                if let Some(w) = word_after(line, "def").or_else(|| word_after(line, "async def")) {
                    add(w, "function");
                } else if let Some(w) = word_after(line, "class") {
                    add(w, "data_object");
                }
            }
            Lang::Js | Lang::Ts => {
                let l = line.strip_prefix("export ").unwrap_or(line);
                let l = l.strip_prefix("default ").unwrap_or(l);
                let l = l.strip_prefix("async ").unwrap_or(l);
                if let Some(w) = word_after(l, "function") {
                    add(w, "function");
                } else if let Some(w) = word_after(l, "class") {
                    add(w, "data_object");
                } else if let Some(w) = ["interface", "type", "enum"]
                    .iter()
                    .filter(|_| lang == Lang::Ts)
                    .find_map(|k| word_after(l, k))
                {
                    add(w, "data_object");
                } else if let Some(w) = word_after(l, "const").or_else(|| word_after(l, "let")) {
                    if l.contains("=>") || l.contains("function") {
                        add(w, "function");
                    }
                }
            }
            Lang::Markdown => {
                if line.starts_with("```") || line.starts_with("~~~") {
                    in_fence = !in_fence;
                } else if !in_fence && raw.starts_with('#') {
                    let level = raw.chars().take_while(|c| *c == '#').count();
                    if level <= 6 && raw[level..].starts_with(' ') {
                        add(&format!("{}{}", "  ".repeat(level - 1), raw[level..].trim()), "title");
                    }
                }
            }
            Lang::Html => {
                if line.starts_with("<style") {
                    in_style = true;
                }
                if in_style && line.contains("</style") {
                    in_style = false;
                }
                for h in ["<h1", "<h2", "<h3", "<section", "<header", "<nav", "<main", "<footer", "<form", "<script"] {
                    if line.starts_with(h) {
                        let id = line.find("id=\"").map(|k| &line[k + 4..]).and_then(|r| r.split('"').next());
                        let name = match id {
                            Some(id) => format!("{}#{id}", &h[1..]),
                            None => h[1..].to_string(),
                        };
                        add(&name, "code");
                        break;
                    }
                }
            }
            Lang::Css => {
                if !raw.starts_with(' ') && !raw.starts_with('\t') && line.ends_with('{') && !line.starts_with('}') {
                    add(line.trim_end_matches('{').trim(), "style");
                }
            }
            Lang::Sql => {
                let l = line.to_lowercase();
                for kw in ["create table", "create view", "create index", "create function", "create or replace function"] {
                    if let Some(r) = l.strip_prefix(kw) {
                        let name: String = r.trim().chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '"')).collect();
                        if !name.is_empty() {
                            add(&format!("{kw} {name}"), "table");
                        }
                        break;
                    }
                }
            }
            Lang::Shell => {
                if let Some(w) = word_after(line, "function") {
                    add(w, "function");
                } else if let Some(p) = line.find("()") {
                    let name = line[..p].trim();
                    if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-')) {
                        add(name, "function");
                    }
                }
            }
            Lang::Yaml => {
                if !raw.starts_with([' ', '\t', '#', '-']) {
                    if let Some(k) = raw.strip_suffix(':').or_else(|| raw.split_once(": ").map(|(k, _)| k)) {
                        add(k, "key");
                    }
                }
            }
            Lang::Toml => {
                if line.starts_with('[') && line.ends_with(']') {
                    add(line.trim_matches(['[', ']']), "table");
                }
            }
            Lang::Json | Lang::Code(_) | Lang::None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(lang: Lang, t: &str) -> Vec<String> {
        outline(lang, t).into_iter().map(|s| s.name).collect()
    }

    #[test]
    fn finds_symbols_per_language() {
        assert_eq!(names(Lang::Rust, "pub fn a() {}\nstruct B;\n    async fn c() {}\nimpl B {\n}\n"), ["a", "B", "c", "impl B"]);
        assert_eq!(names(Lang::Python, "def f():\n    pass\nclass K:\n    def m(self): pass\n"), ["f", "K", "m"]);
        assert_eq!(names(Lang::Js, "export function a() {}\nconst b = () => 1;\nclass C {}\nconst x = 5;\n"), ["a", "b", "C"]);
        assert_eq!(names(Lang::Markdown, "# One\ntext\n```\n# not a heading\n```\n## Two\n"), ["One", "  Two"]);
        assert_eq!(names(Lang::Toml, "[a]\nx=1\n[b.c]\n"), ["a", "b.c"]);
        assert_eq!(names(Lang::Css, ".a {\n  color: red;\n}\nbody {\n}\n"), [".a", "body"]);
        let s = outline(Lang::Python, "x=1\n\ndef late(): pass\n");
        assert_eq!(s[0].line, 3);
    }
}
