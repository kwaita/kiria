//! In-file find & replace (state and matching; the bar itself is drawn in app.rs).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

const MAX_MATCHES: usize = 100_000;

#[derive(Default)]
pub struct FindState {
    pub open: bool,
    pub show_replace: bool,
    pub query: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// Ask the query field to take keyboard focus.
    pub focus_query: bool,
    /// Byte ranges of the matches in the current text.
    pub bytes: Vec<(usize, usize)>,
    /// The same matches as char ranges (what the editor works with).
    pub chars: Vec<(usize, usize)>,
    pub current: Option<usize>,
    key: Option<(u64, String, bool, bool)>,
}

fn text_hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

impl FindState {
    /// Recomputes the matches when the text or the search options changed.
    /// Returns `(rebuilt, new_search)`: the match list was rebuilt, and the
    /// query or options (not just the text) are different from before.
    pub fn refresh(&mut self, text: &str, caret_char: usize) -> (bool, bool) {
        if !self.open || self.query.is_empty() {
            if !self.bytes.is_empty() || self.key.is_some() {
                self.bytes.clear();
                self.chars.clear();
                self.current = None;
                self.key = None;
            }
            return (false, false);
        }
        let key = (
            text_hash(text),
            self.query.clone(),
            self.case_sensitive,
            self.whole_word,
        );
        if self.key.as_ref() == Some(&key) {
            return (false, false);
        }
        let first_time = self.key.as_ref().map(|k| (&k.1, k.2, k.3)) != Some((&key.1, key.2, key.3));
        self.key = Some(key);

        self.bytes = find_all(text, &self.query, self.case_sensitive, self.whole_word);

        // Byte -> char offsets in one pass.
        self.chars.clear();
        let mut m = 0usize;
        let mut char_idx = 0usize;
        let mut starts: Vec<usize> = Vec::with_capacity(self.bytes.len());
        for (byte_idx, _) in text.char_indices() {
            while m < self.bytes.len() && self.bytes[m].0 == byte_idx {
                starts.push(char_idx);
                m += 1;
            }
            char_idx += 1;
        }
        let qlen = self.query.chars().count();
        self.chars = starts.into_iter().map(|c| (c, c + qlen)).collect();

        if self.chars.is_empty() {
            self.current = None;
        } else if first_time || self.current.is_none_or(|c| c >= self.chars.len()) {
            self.current = Some(
                self.chars
                    .iter()
                    .position(|(s, _)| *s >= caret_char)
                    .unwrap_or(0),
            );
        }
        (true, first_time)
    }

    pub fn next(&mut self) -> Option<(usize, usize)> {
        if self.chars.is_empty() {
            return None;
        }
        let i = self.current.map_or(0, |c| (c + 1) % self.chars.len());
        self.current = Some(i);
        Some(self.chars[i])
    }

    pub fn prev(&mut self) -> Option<(usize, usize)> {
        if self.chars.is_empty() {
            return None;
        }
        let n = self.chars.len();
        let i = self.current.map_or(n - 1, |c| (c + n - 1) % n);
        self.current = Some(i);
        Some(self.chars[i])
    }

    pub fn current_range(&self) -> Option<(usize, usize)> {
        self.current.and_then(|i| self.chars.get(i).copied())
    }

    /// Replaces the current match; returns the new text.
    pub fn replace_current(&self, text: &str) -> Option<String> {
        let (b0, b1) = *self.bytes.get(self.current?)?;
        let mut out = String::with_capacity(text.len() + self.replacement.len());
        out.push_str(&text[..b0]);
        out.push_str(&self.replacement);
        out.push_str(&text[b1..]);
        Some(out)
    }

    /// Replaces every match; returns the new text and how many were replaced.
    pub fn replace_all(&self, text: &str) -> (String, usize) {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for &(b0, b1) in &self.bytes {
            out.push_str(&text[last..b0]);
            out.push_str(&self.replacement);
            last = b1;
        }
        out.push_str(&text[last..]);
        (out, self.bytes.len())
    }
}

/// All non-overlapping matches of `query` as byte ranges. Case folding only
/// affects ASCII letters, which keeps byte offsets exact.
pub fn find_all(text: &str, query: &str, case_sensitive: bool, whole_word: bool) -> Vec<(usize, usize)> {
    let t = text.as_bytes();
    let q = query.as_bytes();
    let mut out = Vec::new();
    if q.is_empty() || t.len() < q.len() {
        return out;
    }
    let eq = |a: u8, b: u8| {
        if case_sensitive {
            a == b
        } else {
            a.eq_ignore_ascii_case(&b)
        }
    };
    let mut i = 0;
    while i + q.len() <= t.len() && out.len() < MAX_MATCHES {
        if eq(t[i], q[0]) && t[i..i + q.len()].iter().zip(q).all(|(a, b)| eq(*a, *b)) {
            let end = i + q.len();
            let ok = !whole_word
                || ((i == 0 || !is_word(t[i - 1])) && (end == t.len() || !is_word(t[end])));
            if ok {
                out.push((i, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}
