//! A compact Emmet: `ul>li.item*3`, `div#app.a.b>h1{Hi}+p`, `a[href=x]`, `!`.

const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];

#[derive(Debug, Clone, Default)]
struct El {
    tag: String,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, String)>,
    text: String,
    count: usize,
    children: Vec<El>,
}

/// Where the caret goes: `\u{0}` marks it inside the returned text.
pub const CARET: char = '\u{0}';

const KNOWN: &[&str] = &[
    "div", "span", "p", "a", "ul", "ol", "li", "h1", "h2", "h3", "h4", "h5", "h6", "img", "table", "tr", "td", "th",
    "section", "header", "footer", "nav", "main", "form", "input", "button", "label", "select", "option", "textarea",
    "br", "hr", "article", "aside", "pre", "code", "strong", "em", "script", "style", "link", "meta", "title",
    "head", "body", "html", "iframe", "video", "audio", "canvas", "svg", "small", "b", "i", "u", "blockquote",
];

/// Is this word plausibly an abbreviation (not just ordinary text)?
pub fn looks_like(a: &str) -> bool {
    a == "!" || a.contains(['.', '#', '>', '+', '*', '[', '{', '^']) || KNOWN.contains(&a)
}

pub fn expand(abbrev: &str, unit: &str) -> Option<String> {
    let a = abbrev.trim();
    if a.is_empty() {
        return None;
    }
    if a == "!" || a == "html:5" {
        return Some(format!(
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n{u}<meta charset=\"UTF-8\">\n{u}<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n{u}<title>Document</title>\n</head>\n<body>\n{u}{CARET}\n</body>\n</html>",
            u = unit
        ));
    }
    let roots = parse(a)?;
    let mut out = String::new();
    for (i, el) in roots.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        render(el, 0, unit, &mut out);
    }
    // The caret goes into the first empty element (or the end).
    if !out.contains(CARET) {
        out.push(CARET);
    }
    Some(out)
}

fn parse(a: &str) -> Option<Vec<El>> {
    let b: Vec<char> = a.chars().collect();
    let mut i = 0;
    let mut roots: Vec<El> = Vec::new();
    // `path` is the chain of indexes down to the element new children attach to.
    let mut path: Vec<usize> = Vec::new();
    let mut prev_tag: Option<String> = None;
    let mut first = true;
    while i < b.len() {
        let (el, next) = parse_el(&b, i, prev_tag.as_deref())?;
        i = next;
        prev_tag = Some(el.tag.clone());
        // Attach according to the operator that preceded this element.
        let siblings = children_at(&mut roots, &path);
        siblings.push(el);
        let idx = siblings.len() - 1;
        let _ = first;
        first = false;
        if i >= b.len() {
            break;
        }
        match b[i] {
            '>' => {
                path.push(idx);
                i += 1;
            }
            '+' => i += 1,
            '^' => {
                while i < b.len() && b[i] == '^' {
                    path.pop();
                    i += 1;
                }
            }
            _ => return None,
        }
        if i >= b.len() {
            return None; // dangling operator
        }
    }
    Some(roots)
}

fn children_at<'a>(roots: &'a mut Vec<El>, path: &[usize]) -> &'a mut Vec<El> {
    let mut cur = roots;
    for &p in path {
        cur = &mut cur[p].children;
    }
    cur
}

fn parse_el(b: &[char], mut i: usize, parent_tag: Option<&str>) -> Option<(El, usize)> {
    let mut el = El { count: 1, ..Default::default() };
    let ident = |i: &mut usize| -> String {
        let s = *i;
        while *i < b.len() && (b[*i].is_alphanumeric() || matches!(b[*i], '-' | '_' | ':' | '$')) {
            *i += 1;
        }
        b[s..*i].iter().collect()
    };
    el.tag = ident(&mut i);
    while i < b.len() {
        match b[i] {
            '#' => {
                i += 1;
                el.id = Some(ident(&mut i));
            }
            '.' => {
                i += 1;
                el.classes.push(ident(&mut i));
            }
            '[' => {
                let end = b[i..].iter().position(|c| *c == ']')? + i;
                let body: String = b[i + 1..end].iter().collect();
                for part in body.split_whitespace() {
                    let (k, v) = part.split_once('=').unwrap_or((part, ""));
                    el.attrs.push((k.to_string(), v.trim_matches(['"', '\'']).to_string()));
                }
                i = end + 1;
            }
            '{' => {
                let end = b[i..].iter().position(|c| *c == '}')? + i;
                el.text = b[i + 1..end].iter().collect();
                i = end + 1;
            }
            '*' => {
                i += 1;
                let s = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                el.count = b[s..i].iter().collect::<String>().parse().ok().filter(|n| (1..=100).contains(n))?;
            }
            _ => break,
        }
    }
    if el.tag.is_empty() {
        // `.card` / `#app` / `{text}` alone: div (or li inside lists, tr > td ...).
        el.tag = match parent_tag.unwrap_or("") {
            "ul" | "ol" => "li",
            "table" | "tbody" | "thead" => "tr",
            "tr" => "td",
            "select" => "option",
            "p" | "span" | "em" | "strong" | "a" | "li" | "td" | "label" => "span",
            _ => "div",
        }
        .to_string();
        if el.id.is_none() && el.classes.is_empty() && el.text.is_empty() && el.attrs.is_empty() {
            return None;
        }
    }
    if !el.tag.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    Some((el, i))
}

fn open_tag(el: &El) -> String {
    let mut s = format!("<{}", el.tag);
    if let Some(id) = &el.id {
        s.push_str(&format!(" id=\"{id}\""));
    }
    if !el.classes.is_empty() {
        s.push_str(&format!(" class=\"{}\"", el.classes.join(" ")));
    }
    let mut attrs = el.attrs.clone();
    // Sensible defaults for the usual suspects.
    match el.tag.as_str() {
        "a" if !attrs.iter().any(|a| a.0 == "href") => attrs.push(("href".into(), String::new())),
        "img" => {
            if !attrs.iter().any(|a| a.0 == "src") {
                attrs.push(("src".into(), String::new()));
            }
            if !attrs.iter().any(|a| a.0 == "alt") {
                attrs.push(("alt".into(), String::new()));
            }
        }
        "link" if !attrs.iter().any(|a| a.0 == "rel") => {
            attrs.push(("rel".into(), "stylesheet".into()));
            attrs.push(("href".into(), String::new()));
        }
        "script" if !attrs.iter().any(|a| a.0 == "src") => {}
        "input" if !attrs.iter().any(|a| a.0 == "type") => attrs.push(("type".into(), "text".into())),
        _ => {}
    }
    for (k, v) in attrs {
        s.push_str(&format!(" {k}=\"{v}\""));
    }
    s.push('>');
    s
}

fn render(el: &El, depth: usize, unit: &str, out: &mut String) {
    for n in 0..el.count {
        if n > 0 {
            out.push('\n');
        }
        let pad = unit.repeat(depth);
        let n1 = (n + 1).to_string();
        let sub = |s: &str| s.replace('$', &n1);
        let mut e = el.clone();
        e.classes = e.classes.iter().map(|c| sub(c)).collect();
        e.id = e.id.as_deref().map(sub);
        e.text = sub(&e.text);
        out.push_str(&pad);
        out.push_str(&open_tag(&e));
        if VOID.contains(&el.tag.as_str()) {
            continue;
        }
        if el.children.is_empty() {
            if e.text.is_empty() && !out.contains(CARET) {
                out.push(CARET);
            }
            out.push_str(&e.text);
            out.push_str(&format!("</{}>", el.tag));
        } else {
            out.push('\n');
            for (i, c) in el.children.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                render(c, depth + 1, unit, out);
            }
            out.push('\n');
            out.push_str(&pad);
            out.push_str(&format!("</{}>", el.tag));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(a: &str) -> String {
        expand(a, "  ").unwrap().replace(CARET, "|")
    }

    #[test]
    fn basics() {
        assert_eq!(ex("div"), "<div>|</div>");
        assert_eq!(ex("p{Hello}"), "<p>Hello</p>|");
        assert_eq!(ex("a"), "<a href=\"\">|</a>");
        assert_eq!(ex("div#app.a.b"), "<div id=\"app\" class=\"a b\">|</div>");
        assert_eq!(ex(".card"), "<div class=\"card\">|</div>");
        assert_eq!(ex("img"), "<img src=\"\" alt=\"\">|");
        assert_eq!(ex("a[href=x.html]{go}"), "<a href=\"x.html\">go</a>|");
    }

    #[test]
    fn nesting_and_multiplication() {
        assert_eq!(ex("ul>li*2"), "<ul>\n  <li>|</li>\n  <li></li>\n</ul>");
        assert_eq!(ex("ul>.item$*2"), "<ul>\n  <li class=\"item1\">|</li>\n  <li class=\"item2\"></li>\n</ul>");
        assert_eq!(ex("div>h1{T}+p{B}"), "<div>\n  <h1>T</h1>\n  <p>B</p>\n</div>|");
        assert_eq!(ex("div>ul>li^p"), "<div>\n  <ul>\n    <li>|</li>\n  </ul>\n  <p></p>\n</div>");
        assert_eq!(ex("table>tr>td*2"), "<table>\n  <tr>\n    <td>|</td>\n    <td></td>\n  </tr>\n</table>");
    }

    #[test]
    fn boilerplate_and_rejects() {
        assert!(ex("!").starts_with("<!DOCTYPE html>"));
        assert!(ex("!").contains("<body>\n  |\n</body>"));
        assert!(expand("", "  ").is_none());
        assert!(expand("ul>", "  ").is_none());
        assert!(expand("1abc", "  ").is_none());
        assert!(expand("div*0", "  ").is_none());
    }
}
