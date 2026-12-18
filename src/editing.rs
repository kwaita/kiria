//! The editing engine: typing, auto-indent, bracket pairing, Tab handling and
//! multi-cursor edits. Pure logic on `char` indices, so it can be unit-tested.

use crate::highlight::Lang;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cur {
    pub anchor: usize,
    pub head: usize,
    /// The cursor egui's own text widget shows (and the status bar reports).
    pub primary: bool,
}

impl Cur {
    pub fn new(anchor: usize, head: usize, primary: bool) -> Self {
        Self { anchor, head, primary }
    }
    pub fn lo(&self) -> usize {
        self.anchor.min(self.head)
    }
    pub fn hi(&self) -> usize {
        self.anchor.max(self.head)
    }
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }
}

#[derive(Clone, Debug)]
pub struct Cfg {
    pub tab_spaces: bool,
    pub tab_width: usize,
    pub auto_indent: bool,
    pub auto_pair: bool,
    pub lang: Lang,
    /// HTML: typing `>` of an opening tag adds the closing tag.
    pub html_auto_close: bool,
    /// HTML: typing `</` completes the closing tag of the innermost open element.
    pub html_close_on_slash: bool,
    /// HTML: write void elements as `<br />`.
    pub html_self_close_void: bool,
    /// HTML: Enter between `<div>|</div>` opens an indented block.
    pub html_indent_between: bool,
    /// HTML: Tab expands an Emmet abbreviation before the caret.
    pub html_emmet: bool,
}

impl Cfg {
    fn unit(&self) -> Vec<char> {
        if self.tab_spaces {
            vec![' '; self.tab_width.max(1)]
        } else {
            vec!['\t']
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Text(String),
    Paste(String),
    Enter,
    Tab { shift: bool },
    Backspace,
    Delete,
    Left { sel: bool },
    Right { sel: bool },
    Up { sel: bool },
    Down { sel: bool },
    Home { sel: bool },
    End { sel: bool },
}

// ------------------------------------------------------------------- helpers

fn line_start(ch: &[char], pos: usize) -> usize {
    let mut i = pos.min(ch.len());
    while i > 0 && ch[i - 1] != '\n' {
        i -= 1;
    }
    i
}

fn line_end(ch: &[char], pos: usize) -> usize {
    let mut i = pos.min(ch.len());
    while i < ch.len() && ch[i] != '\n' {
        i += 1;
    }
    i
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn closer_of(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'' | '`')
}

fn replace(ch: &mut Vec<char>, lo: usize, hi: usize, with: &[char]) {
    ch.splice(lo..hi, with.iter().copied());
}

/// Sorts cursors and merges the ones that overlap.
pub fn normalize(curs: &mut Vec<Cur>) {
    curs.sort_by_key(|c| (c.lo(), c.hi()));
    let mut out: Vec<Cur> = Vec::with_capacity(curs.len());
    for c in curs.drain(..) {
        if let Some(last) = out.last_mut() {
            let touch = c.lo() == last.hi() && (c.is_empty() || last.is_empty());
            if c.lo() < last.hi() || touch {
                let (lo, hi) = (last.lo().min(c.lo()), last.hi().max(c.hi()));
                last.primary |= c.primary;
                last.anchor = lo;
                last.head = hi;
                continue;
            }
        }
        out.push(c);
    }
    *curs = out;
}

// ------------------------------------------------------------------- applying

/// Applies `op` at every cursor. Returns true when the text changed.
pub fn apply(op: &Op, text: &mut String, curs: &mut Vec<Cur>, cfg: &Cfg) -> bool {
    let mut ch: Vec<char> = text.chars().collect();
    for c in curs.iter_mut() {
        c.anchor = c.anchor.min(ch.len());
        c.head = c.head.min(ch.len());
    }
    normalize(curs);

    let changed = match op {
        Op::Left { .. } | Op::Right { .. } | Op::Up { .. } | Op::Down { .. } | Op::Home { .. } | Op::End { .. } => {
            move_all(op, &ch, curs);
            false
        }
        _ => {
            let mut changed = false;
            let mut delta: isize = 0;
            for i in 0..curs.len() {
                let mut c = curs[i];
                c.anchor = (c.anchor as isize + delta) as usize;
                c.head = (c.head as isize + delta) as usize;
                let (nc, d, ch_changed) = edit_one(op, &mut ch, c, cfg);
                delta += d;
                changed |= ch_changed;
                curs[i] = nc;
            }
            changed
        }
    };
    normalize(curs);
    if changed {
        *text = ch.into_iter().collect();
    }
    changed
}

/// Tab after an abbreviation such as `ul>li*3` expands it.
fn emmet_on_tab(ch: &mut Vec<char>, c: Cur, cfg: &Cfg) -> Option<(Cur, isize, bool)> {
    let pos = c.lo();
    let ls = line_start(ch, pos);
    let mut s = pos;
    while s > ls && !ch[s - 1].is_whitespace() {
        s -= 1;
    }
    let abbrev: String = ch[s..pos].iter().collect();
    if abbrev.is_empty() || abbrev.contains('<') || !crate::emmet::looks_like(&abbrev) {
        return None;
    }
    // Not while typing inside a tag: an earlier '<' on this line with no '>' after it.
    let before: String = ch[ls..s].iter().collect();
    if let Some(lt) = before.rfind('<') {
        if !before[lt..].contains('>') {
            return None;
        }
    }
    let unit: String = cfg.unit().iter().collect();
    let expanded = crate::emmet::expand(&abbrev, &unit)?;
    let indent: String = ch[ls..s].iter().take_while(|c| **c == ' ' || **c == '\t').collect();
    let text = expanded.replace('\n', &format!("\n{indent}"));
    let caret_at = text.chars().position(|c| c == crate::emmet::CARET).unwrap_or(text.chars().count());
    let ins: Vec<char> = text.chars().filter(|c| *c != crate::emmet::CARET).collect();
    replace(ch, s, pos, &ins);
    let delta = ins.len() as isize - (pos - s) as isize;
    Some((caret(s + caret_at, c.primary), delta, true))
}

/// Enter at the end of a Markdown list item starts the next item; on an empty item it ends the list.
fn md_list_enter(ch: &mut Vec<char>, c: Cur, ls: usize) -> Option<(Cur, isize, bool)> {
    let pos = c.lo();
    let le = line_end(ch, pos);
    if pos != le {
        return None; // only when the caret is at the end of the line
    }
    let line: String = ch[ls..le].iter().collect();
    let indent_len = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent_len..];
    // "- ", "* ", "+ ", "1. ", "1) ", optionally followed by a "[ ] " task box.
    let (marker, next_marker) = if let Some(m) = ["- ", "* ", "+ "].iter().find(|m| rest.starts_with(**m)) {
        ((*m).to_string(), (*m).to_string())
    } else {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let after = &rest[digits.len()..];
        if !digits.is_empty() && digits.len() < 9 && (after.starts_with(". ") || after.starts_with(") ")) {
            let n: u64 = digits.parse().ok()?;
            (format!("{digits}{}", &after[..2]), format!("{}{}", n + 1, &after[..2]))
        } else {
            return None;
        }
    };
    let after_marker = &rest[marker.len()..];
    let task = ["[ ] ", "[x] ", "[X] "].iter().find(|t| after_marker.starts_with(**t)).map(|_| "[ ] ").unwrap_or("");
    let content = after_marker[if task.is_empty() { 0 } else { 4 }..].trim();
    let indent: Vec<char> = ch[ls..ls + indent_len].to_vec();
    if content.is_empty() {
        // An empty item: remove the marker and leave a blank line.
        let removed = le - ls;
        replace(ch, ls, le, &[]);
        return Some((caret(ls, c.primary), -(removed as isize), true));
    }
    let mut ins: Vec<char> = vec!['\n'];
    ins.extend(&indent);
    ins.extend(next_marker.chars());
    ins.extend(task.chars());
    replace(ch, pos, pos, &ins);
    Some((caret(pos + ins.len(), c.primary), ins.len() as isize, true))
}

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];

/// Name of the innermost element still open just before `upto`.
fn innermost_open_tag(ch: &[char], upto: usize) -> Option<String> {
    let mut stack: Vec<String> = Vec::new();
    let mut i = 0;
    while i < upto {
        if ch[i] != '<' {
            i += 1;
            continue;
        }
        let at = |k: usize| ch.get(k).copied().unwrap_or(' ');
        if at(i + 1) == '!' && at(i + 2) == '-' && at(i + 3) == '-' {
            let mut k = i + 4;
            while k + 2 < upto && !(ch[k] == '-' && ch[k + 1] == '-' && ch[k + 2] == '>') {
                k += 1;
            }
            i = k + 3;
            continue;
        }
        if matches!(at(i + 1), '!' | '?' | '%') {
            while i < upto && ch[i] != '>' {
                i += 1;
            }
            continue;
        }
        let closing = at(i + 1) == '/';
        let ns = i + 1 + closing as usize;
        let mut ne = ns;
        while ne < upto && (ch[ne].is_alphanumeric() || matches!(ch[ne], '-' | ':' | '_')) {
            ne += 1;
        }
        if ne == ns || !ch[ns].is_alphabetic() {
            i += 1;
            continue;
        }
        let name: String = ch[ns..ne].iter().collect::<String>().to_lowercase();
        // Find the end of the tag, honouring quotes.
        let mut k = ne;
        let mut q: Option<char> = None;
        while k < upto {
            match (q, ch[k]) {
                (Some(x), c) if c == x => q = None,
                (None, c @ ('"' | '\'')) => q = Some(c),
                (None, '>') => break,
                _ => {}
            }
            k += 1;
        }
        if k >= upto {
            return stack.pop(); // inside an unfinished tag: ignore it
        }
        let self_closed = ch[k - 1] == '/';
        if closing {
            if let Some(p) = stack.iter().rposition(|n| *n == name) {
                stack.truncate(p);
            }
        } else if !self_closed && !VOID_TAGS.contains(&name.as_str()) {
            stack.push(name);
        }
        i = k + 1;
    }
    stack.pop()
}

/// HTML-only typing helpers: auto-close `<tag>` and complete `</`.
fn html_close_logic(ch: &mut Vec<char>, c: Cur, typed: char, cfg: &Cfg) -> Option<(Cur, isize, bool)> {
    let pos = c.lo();
    match typed {
        '>' if cfg.html_auto_close => {
            // Walk back to the '<' of this tag (not past another '<' or '>').
            let mut s = pos;
            while s > 0 && pos - s < 4000 {
                match ch[s - 1] {
                    '<' => break,
                    '>' | '\n' if ch[s - 1] == '>' => return None,
                    _ => s -= 1,
                }
            }
            if s == 0 || ch[s - 1] != '<' {
                return None;
            }
            let inner: String = ch[s..pos].iter().collect();
            let first = inner.chars().next()?;
            if !first.is_alphabetic() || inner.ends_with('/') {
                return None;
            }
            let name: String = inner
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | ':' | '_'))
                .collect::<String>()
                .to_lowercase();
            // Inside an attribute value (odd number of quotes)? Then '>' is plain text.
            let quotes = inner.chars().filter(|c| *c == '"').count() % 2 + inner.chars().filter(|c| *c == '\'').count() % 2;
            if quotes > 0 {
                return None;
            }
            if VOID_TAGS.contains(&name.as_str()) {
                if cfg.html_self_close_void {
                    let ins: Vec<char> = if inner.ends_with(' ') { "/>".chars().collect() } else { " />".chars().collect() };
                    replace(ch, pos, pos, &ins);
                    return Some((caret(pos + ins.len(), c.primary), ins.len() as isize, true));
                }
                return None;
            }
            // Already closed right here? (`<div>|</div>`)
            let close: Vec<char> = format!("</{name}>").chars().collect();
            if ch.get(pos..pos + close.len()).is_some_and(|w| w == close.as_slice()) {
                return None;
            }
            let mut ins = vec!['>'];
            ins.extend(&close);
            replace(ch, pos, pos, &ins);
            Some((caret(pos + 1, c.primary), ins.len() as isize, true))
        }
        '/' if cfg.html_close_on_slash && pos > 0 && ch[pos - 1] == '<' => {
            let name = innermost_open_tag(ch, pos - 1)?;
            let mut ins: Vec<char> = vec!['/'];
            ins.extend(name.chars());
            if ch.get(pos) != Some(&'>') {
                ins.push('>');
            }
            let caret_at = pos + 1 + name.chars().count() + 1;
            // An auto-inserted `</name>` already follows the caret: reuse it.
            let existing: Vec<char> = format!("</{name}>").chars().collect();
            let skip = if ch.get(pos..pos + existing.len()).is_some_and(|w| w == existing.as_slice()) {
                existing.len()
            } else {
                0
            };
            replace(ch, pos, pos + skip, &ins);
            Some((caret(caret_at, c.primary), ins.len() as isize - skip as isize, true))
        }
        _ => None,
    }
}

fn caret(pos: usize, primary: bool) -> Cur {
    Cur::new(pos, pos, primary)
}

/// Edits one cursor. Returns (new cursor, net length change, text changed).
fn edit_one(op: &Op, ch: &mut Vec<char>, c: Cur, cfg: &Cfg) -> (Cur, isize, bool) {
    let (lo, hi) = (c.lo(), c.hi());
    let removed = (hi - lo) as isize;
    match op {
        Op::Text(s) | Op::Paste(s) => {
            let chars: Vec<char> = s.chars().collect();
            if let (Op::Text(_), Lang::Html, 1, true) = (op, cfg.lang, chars.len(), lo == hi) {
                if let Some(r) = html_close_logic(ch, c, chars[0], cfg) {
                    return r;
                }
            }
            if let (Op::Text(_), true, 1) = (op, cfg.auto_pair, chars.len()) {
                if let Some(r) = pair_logic(ch, c, chars[0]) {
                    return r;
                }
            }
            replace(ch, lo, hi, &chars);
            (caret(lo + chars.len(), c.primary), chars.len() as isize - removed, true)
        }
        Op::Enter => {
            let ls = line_start(ch, lo);
            if cfg.lang == Lang::Markdown && lo == hi && cfg.auto_indent {
                if let Some(r) = md_list_enter(ch, c, ls) {
                    return r;
                }
            }
            let mut ws_end = ls;
            while ws_end < lo && (ch[ws_end] == ' ' || ch[ws_end] == '\t') {
                ws_end += 1;
            }
            let mut ins = vec!['\n'];
            let mut caret_off = 1;
            if cfg.auto_indent {
                let indent: Vec<char> = ch[ls..ws_end].to_vec();
                ins.extend(&indent);
                caret_off = ins.len();
                let mut p = lo;
                while p > ls && (ch[p - 1] == ' ' || ch[p - 1] == '\t') {
                    p -= 1;
                }
                let prev = if p > ls { Some(ch[p - 1]) } else { None };
                let between_tags = cfg.lang == Lang::Html
                    && cfg.html_indent_between
                    && prev == Some('>')
                    && ch.get(hi) == Some(&'<')
                    && ch.get(hi + 1) == Some(&'/');
                let opener = matches!(prev, Some('{' | '[' | '(')) || (cfg.lang == Lang::Python && prev == Some(':')) || between_tags;
                if opener {
                    ins.extend(cfg.unit());
                    caret_off = ins.len();
                    let next = ch.get(hi).copied();
                    if between_tags || (prev.and_then(closer_of).is_some() && next == prev.and_then(closer_of)) {
                        ins.push('\n');
                        ins.extend(&indent);
                    }
                }
            }
            replace(ch, lo, hi, &ins);
            (caret(lo + caret_off, c.primary), ins.len() as isize - removed, true)
        }
        Op::Tab { shift: false } => {
            let multi_line = ch[lo..hi].contains(&'\n');
            let unit = cfg.unit();
            if !multi_line && lo == hi && cfg.lang == Lang::Html && cfg.html_emmet {
                if let Some(r) = emmet_on_tab(ch, c, cfg) {
                    return r;
                }
            }
            if !multi_line {
                let ins: Vec<char> = if cfg.tab_spaces {
                    let col = lo - line_start(ch, lo);
                    vec![' '; cfg.tab_width - col % cfg.tab_width.max(1)]
                } else {
                    vec!['\t']
                };
                replace(ch, lo, hi, &ins);
                return (caret(lo + ins.len(), c.primary), ins.len() as isize - removed, true);
            }
            // Indent every line the selection touches.
            let mut starts = vec![line_start(ch, lo)];
            let mut p = starts[0];
            loop {
                let e = line_end(ch, p);
                if e >= hi || e >= ch.len() {
                    break;
                }
                p = e + 1;
                if p >= hi {
                    break;
                }
                starts.push(p);
            }
            let (mut a, mut h) = (c.anchor, c.head);
            for &s in starts.iter().rev() {
                replace(ch, s, s, &unit);
                if a >= s {
                    a += unit.len();
                }
                if h >= s {
                    h += unit.len();
                }
            }
            (Cur::new(a, h, c.primary), (unit.len() * starts.len()) as isize, true)
        }
        Op::Tab { shift: true } => {
            let mut starts = vec![line_start(ch, lo)];
            let mut p = starts[0];
            while let Some(e) = (line_end(ch, p) < hi.max(lo)).then(|| line_end(ch, p)) {
                if e >= ch.len() {
                    break;
                }
                p = e + 1;
                if p >= hi {
                    break;
                }
                starts.push(p);
            }
            let (mut a, mut h) = (c.anchor, c.head);
            let mut total = 0usize;
            for &s in starts.iter().rev() {
                let r = if ch.get(s) == Some(&'\t') {
                    1
                } else {
                    ch[s..].iter().take(cfg.tab_width.max(1)).take_while(|x| **x == ' ').count()
                };
                if r == 0 {
                    continue;
                }
                replace(ch, s, s + r, &[]);
                total += r;
                let fix = |x: usize| if x >= s + r { x - r } else if x > s { s } else { x };
                a = fix(a);
                h = fix(h);
            }
            (Cur::new(a, h, c.primary), -(total as isize), total > 0)
        }
        Op::Backspace => {
            if lo != hi {
                replace(ch, lo, hi, &[]);
                return (caret(lo, c.primary), -removed, true);
            }
            if lo == 0 {
                return (c, 0, false);
            }
            let prev = ch[lo - 1];
            let next = ch.get(lo).copied();
            if cfg.auto_pair
                && ((closer_of(prev).is_some() && next == closer_of(prev)) || (is_quote(prev) && next == Some(prev)))
            {
                replace(ch, lo - 1, lo + 1, &[]);
                return (caret(lo - 1, c.primary), -2, true);
            }
            let ls = line_start(ch, lo);
            if cfg.tab_spaces && lo > ls && ch[ls..lo].iter().all(|x| *x == ' ') {
                let w = cfg.tab_width.max(1);
                let n = (lo - ls - 1) % w + 1;
                replace(ch, lo - n, lo, &[]);
                return (caret(lo - n, c.primary), -(n as isize), true);
            }
            replace(ch, lo - 1, lo, &[]);
            (caret(lo - 1, c.primary), -1, true)
        }
        Op::Delete => {
            if lo != hi {
                replace(ch, lo, hi, &[]);
                return (caret(lo, c.primary), -removed, true);
            }
            if lo >= ch.len() {
                return (c, 0, false);
            }
            replace(ch, lo, lo + 1, &[]);
            (caret(lo, c.primary), -1, true)
        }
        _ => (c, 0, false),
    }
}

/// Bracket / quote pairing for one typed character.
fn pair_logic(ch: &mut Vec<char>, c: Cur, t: char) -> Option<(Cur, isize, bool)> {
    let (lo, hi) = (c.lo(), c.hi());
    let prev = if lo > 0 { Some(ch[lo - 1]) } else { None };
    let next = ch.get(hi).copied();
    let closer = closer_of(t).or(if is_quote(t) { Some(t) } else { None });

    // Wrap a selection.
    if lo != hi {
        let closer = closer?;
        replace(ch, hi, hi, &[closer]);
        replace(ch, lo, lo, &[t]);
        let (a, h) = if c.anchor <= c.head { (lo + 1, hi + 1) } else { (hi + 1, lo + 1) };
        return Some((Cur::new(a, h, c.primary), 2, true));
    }
    // Typing a closer that is already there: step over it.
    if matches!(t, ')' | ']' | '}') || is_quote(t) {
        if next == Some(t) {
            return Some((caret(lo + 1, c.primary), 0, false));
        }
    }
    let closer = closer?;
    let next_ok = next.is_none_or(|n| n.is_whitespace() || matches!(n, ')' | ']' | '}' | ',' | ';' | ':'));
    if closer_of(t).is_some() {
        if next_ok {
            replace(ch, lo, lo, &[t, closer]);
            return Some((caret(lo + 1, c.primary), 2, true));
        }
        return None;
    }
    // Quotes: not after a word character (apostrophes, string ends) or before one.
    let prev_ok = prev.is_none_or(|p| !is_word(p) && p != t);
    if prev_ok && next.is_none_or(|n| !is_word(n)) {
        replace(ch, lo, lo, &[t, closer]);
        return Some((caret(lo + 1, c.primary), 2, true));
    }
    None
}

// ------------------------------------------------------------------ movement

fn move_all(op: &Op, ch: &[char], curs: &mut [Cur]) {
    for c in curs.iter_mut() {
        let (lo, hi) = (c.lo(), c.hi());
        let (sel, pos) = match op {
            Op::Left { sel } => (*sel, if !*sel && lo != hi { lo } else { c.head.saturating_sub(1) }),
            Op::Right { sel } => (*sel, if !*sel && lo != hi { hi } else { (c.head + 1).min(ch.len()) }),
            Op::Home { sel } => (*sel, line_start(ch, c.head)),
            Op::End { sel } => (*sel, line_end(ch, c.head)),
            Op::Up { sel } => (*sel, vertical(ch, c.head, true).unwrap_or(0)),
            Op::Down { sel } => (*sel, vertical(ch, c.head, false).unwrap_or(ch.len())),
            _ => continue,
        };
        c.head = pos;
        if !sel {
            c.anchor = pos;
        }
    }
}

/// Position one line above/below `pos`, same column (clamped). None on the first/last line.
fn vertical(ch: &[char], pos: usize, up: bool) -> Option<usize> {
    let ls = line_start(ch, pos);
    let col = pos - ls;
    if up {
        if ls == 0 {
            return None;
        }
        let pls = line_start(ch, ls - 1);
        Some(pls + col.min(ls - 1 - pls))
    } else {
        let le = line_end(ch, pos);
        if le >= ch.len() {
            return None;
        }
        let nls = le + 1;
        let nle = line_end(ch, nls);
        Some(nls + col.min(nle - nls))
    }
}

/// Adds a caret on the line above the top-most (or below the bottom-most) cursor.
pub fn add_cursor_vertical(text: &str, curs: &mut Vec<Cur>, up: bool) {
    let ch: Vec<char> = text.chars().collect();
    normalize(curs);
    let reference = if up { curs.first() } else { curs.last() };
    if let Some(r) = reference {
        if let Some(pos) = vertical(&ch, r.head, up) {
            curs.push(caret(pos, false));
            normalize(curs);
        }
    }
}

/// Text of all selections joined by newlines (for copy / cut).
pub fn selected_text(text: &str, curs: &[Cur]) -> String {
    let ch: Vec<char> = text.chars().collect();
    curs.iter()
        .filter(|c| !c.is_empty())
        .map(|c| ch[c.lo().min(ch.len())..c.hi().min(ch.len())].iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Cfg {
        Cfg {
            tab_spaces: true,
            tab_width: 4,
            auto_indent: true,
            auto_pair: true,
            lang: Lang::None,
            html_auto_close: true,
            html_close_on_slash: true,
            html_self_close_void: false,
            html_indent_between: true,
            html_emmet: true,
        }
    }
    fn html() -> Cfg {
        Cfg { lang: Lang::Html, ..cfg() }
    }
    fn run_html(op: Op, text: &str, at_pos: usize, cf: Cfg) -> (String, usize) {
        let mut t = text.to_owned();
        let mut c = vec![caret(at_pos, true)];
        apply(&op, &mut t, &mut c, &cf);
        (t, c[0].lo())
    }

    #[test]
    fn html_auto_closes_tags() {
        let (t, p) = run_html(Op::Text(">".into()), "<div class=\"a\"", 14, html());
        assert_eq!(t, "<div class=\"a\"></div>");
        assert_eq!(p, 15);
        // Void elements, closing tags, comments and existing closers are left alone.
        assert_eq!(run_html(Op::Text(">".into()), "<br", 3, html()).0, "<br>");
        assert_eq!(run_html(Op::Text(">".into()), "</div", 5, html()).0, "</div>");
        assert_eq!(run_html(Op::Text(">".into()), "<div</div>", 4, html()).0.matches("</div>").count(), 1);
        assert_eq!(run_html(Op::Text(">".into()), "a > b", 3, html()).0, "a >> b");
        assert_eq!(run_html(Op::Text(">".into()), "<a href=\"x", 10, html()).0, "<a href=\"x>");
        // Off switch and other languages.
        assert_eq!(run_html(Op::Text(">".into()), "<p", 2, Cfg { html_auto_close: false, ..html() }).0, "<p>");
        assert_eq!(run_html(Op::Text(">".into()), "<p", 2, cfg()).0, "<p>");
        // <br /> style.
        assert_eq!(run_html(Op::Text(">".into()), "<br", 3, Cfg { html_self_close_void: true, ..html() }).0, "<br />");
    }

    #[test]
    fn html_completes_closing_tag_after_slash() {
        let (t, p) = run_html(Op::Text("/".into()), "<ul><li>a<", 10, html());
        assert_eq!(t, "<ul><li>a</li>");
        assert_eq!(p, 14);
        let (t, _) = run_html(Op::Text("/".into()), "<div><br><p>x</p><", 18, html());
        assert_eq!(t, "<div><br><p>x</p></div>");
        assert_eq!(run_html(Op::Text("/".into()), "<", 1, html()).0, "</");
        // The closer that auto-close added is reused, not doubled.
        let (t, p) = run_html(Op::Text("/".into()), "<b>x<</b>", 5, html());
        assert_eq!(t, "<b>x</b>");
        assert_eq!(p, 8);
    }

    #[test]
    fn tab_expands_emmet_in_html_only() {
        let (t, p) = run_html(Op::Tab { shift: false }, "<body>\n  ul>li*2", 17, html());
        assert_eq!(t, "<body>\n  <ul>\n      <li></li>\n      <li></li>\n  </ul>");
        assert_eq!(p, "<body>\n  <ul>\n      <li>".chars().count());
        // Ordinary words and other languages are left alone.
        assert_eq!(run_html(Op::Tab { shift: false }, "hello", 5, html()).0, "hello   ");
        assert_eq!(run_html(Op::Tab { shift: false }, "div", 3, cfg()).0, "div ");
        assert_eq!(run_html(Op::Tab { shift: false }, "<a href=x.y", 11, html()).0, "<a href=x.y ");
    }

    #[test]
    fn markdown_lists_continue_on_enter() {
        let md = || Cfg { lang: Lang::Markdown, ..cfg() };
        assert_eq!(run_html(Op::Enter, "- one", 5, md()).0, "- one\n- ");
        assert_eq!(run_html(Op::Enter, "  * deep", 8, md()).0, "  * deep\n  * ");
        assert_eq!(run_html(Op::Enter, "9. nine", 7, md()).0, "9. nine\n10. ");
        assert_eq!(run_html(Op::Enter, "- [x] done", 10, md()).0, "- [x] done\n- [ ] ");
        // An empty item ends the list.
        let (t, p) = run_html(Op::Enter, "- one\n- ", 8, md());
        assert_eq!((t.as_str(), p), ("- one\n", 6));
        // Not at the end of the line, or not a list.
        assert_eq!(run_html(Op::Enter, "- one", 3, md()).0, "- o\nne");
        assert_eq!(run_html(Op::Enter, "text", 4, md()).0, "text\n");
        assert_eq!(run_html(Op::Enter, "- one", 5, cfg()).0, "- one\n");
    }

    #[test]
    fn html_enter_between_tags_indents() {
        let (t, p) = run_html(Op::Enter, "<div></div>", 5, html());
        assert_eq!(t, "<div>\n    \n</div>");
        assert_eq!(p, 10);
    }
    fn run(op: Op, text: &str, curs: Vec<Cur>) -> (String, Vec<Cur>) {
        let mut t = text.to_owned();
        let mut c = curs;
        apply(&op, &mut t, &mut c, &cfg());
        (t, c)
    }
    fn at(p: usize) -> Cur {
        caret(p, true)
    }

    #[test]
    fn pairs_brackets_and_steps_over() {
        let (t, c) = run(Op::Text("(".into()), "", vec![at(0)]);
        assert_eq!((t.as_str(), c[0].head), ("()", 1));
        let (t, c) = run(Op::Text(")".into()), "()", vec![at(1)]);
        assert_eq!((t.as_str(), c[0].head), ("()", 2));
    }

    #[test]
    fn quotes_skip_after_word_char() {
        let (t, _) = run(Op::Text("'".into()), "don", vec![at(3)]);
        assert_eq!(t, "don'");
        let (t, c) = run(Op::Text("\"".into()), "x = ", vec![at(4)]);
        assert_eq!((t.as_str(), c[0].head), ("x = \"\"", 5));
    }

    #[test]
    fn wraps_selection() {
        let (t, c) = run(Op::Text("[".into()), "abc", vec![Cur::new(0, 3, true)]);
        assert_eq!(t, "[abc]");
        assert_eq!((c[0].lo(), c[0].hi()), (1, 4));
    }

    #[test]
    fn enter_between_braces_expands() {
        let (t, c) = run(Op::Enter, "fn x() {}", vec![at(8)]);
        assert_eq!(t, "fn x() {\n    \n}");
        assert_eq!(c[0].head, 13);
        let (t, _) = run(Op::Enter, "    let a = 1;", vec![at(14)]);
        assert_eq!(t, "    let a = 1;\n    ");
    }

    #[test]
    fn python_colon_indents() {
        let mut t = "if x:".to_owned();
        let mut c = vec![at(5)];
        let mut cf = cfg();
        cf.lang = Lang::Python;
        apply(&Op::Enter, &mut t, &mut c, &cf);
        assert_eq!(t, "if x:\n    ");
    }

    #[test]
    fn tab_inserts_spaces_to_next_stop() {
        let (t, c) = run(Op::Tab { shift: false }, "ab", vec![at(2)]);
        assert_eq!((t.as_str(), c[0].head), ("ab  ", 4));
    }

    #[test]
    fn indent_and_outdent_selected_lines() {
        let (t, _) = run(Op::Tab { shift: false }, "a\nb\nc", vec![Cur::new(0, 3, true)]);
        assert_eq!(t, "    a\n    b\nc");
        let (t, _) = run(Op::Tab { shift: true }, "    a\n    b\nc", vec![Cur::new(0, 9, true)]);
        assert_eq!(t, "a\nb\nc");
    }

    #[test]
    fn backspace_removes_empty_pair_and_indent_step() {
        let (t, c) = run(Op::Backspace, "()", vec![at(1)]);
        assert_eq!((t.as_str(), c[0].head), ("", 0));
        let (t, c) = run(Op::Backspace, "        x", vec![at(8)]);
        assert_eq!((t.as_str(), c[0].head), ("    x", 4));
    }

    #[test]
    fn multi_cursor_typing_and_backspace() {
        let curs = vec![caret(1, false), caret(3, true), caret(5, false)];
        let (t, c) = run(Op::Text("x".into()), "a\nb\nc", curs);
        assert_eq!(t, "ax\nbx\ncx");
        assert_eq!(c.iter().map(|c| c.head).collect::<Vec<_>>(), vec![2, 5, 8]);
        assert_eq!(c.iter().filter(|c| c.primary).count(), 1);
        let (t, _) = run(Op::Backspace, "ax\nbx\ncx", c);
        assert_eq!(t, "a\nb\nc");
    }

    #[test]
    fn add_cursor_below_keeps_column() {
        let mut c = vec![at(2)];
        add_cursor_vertical("abc\ndefg\nhi", &mut c, false);
        assert_eq!(c.iter().map(|c| c.head).collect::<Vec<_>>(), vec![2, 6]);
        add_cursor_vertical("abc\ndefg\nhi", &mut c, false);
        assert_eq!(c.last().unwrap().head, 11);
    }

    #[test]
    fn arrows_move_every_cursor() {
        let (_, c) = run(Op::Right { sel: false }, "ab\ncd", vec![at(0), at(3)]);
        assert_eq!(c.iter().map(|c| c.head).collect::<Vec<_>>(), vec![1, 4]);
        let (_, c) = run(Op::End { sel: true }, "ab\ncd", vec![at(0), at(3)]);
        assert_eq!(c.iter().map(|c| (c.lo(), c.hi())).collect::<Vec<_>>(), vec![(0, 2), (3, 5)]);
    }
}
