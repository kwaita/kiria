//! Line-level diff between a document and the text it was opened with.
//! Used for the change markers next to the line numbers.

use similar::TextDiff;

const MAX_LINES: usize = 30_000;

#[derive(Default, Debug)]
pub struct LineDiff {
    /// Per line of the new text: 0 = unchanged, 1 = added, 2 = modified.
    pub marks: Vec<u8>,
    /// Lines in front of which something was deleted (may equal the line count).
    pub removed: Vec<usize>,
}

pub fn compute(old: &str, new: &str) -> LineDiff {
    let n_new = new.split('\n').count();
    let mut d = LineDiff {
        marks: vec![0; n_new],
        removed: Vec::new(),
    };
    if n_new > MAX_LINES || old.split('\n').count() > MAX_LINES || old == new {
        return d;
    }
    let diff = TextDiff::from_lines(old, new);
    for op in diff.ops() {
        let (tag, old_r, new_r) = op.as_tag_tuple();
        match tag {
            similar::DiffTag::Equal => {}
            similar::DiffTag::Delete => d.removed.push(new_r.start.min(n_new)),
            similar::DiffTag::Insert => {
                for l in new_r {
                    if let Some(m) = d.marks.get_mut(l) {
                        *m = 1;
                    }
                }
            }
            similar::DiffTag::Replace => {
                let common = old_r.len().min(new_r.len());
                for (k, l) in new_r.clone().enumerate() {
                    if let Some(m) = d.marks.get_mut(l) {
                        *m = if k < common { 2 } else { 1 };
                    }
                }
                if old_r.len() > new_r.len() {
                    d.removed.push(new_r.end.min(n_new));
                }
            }
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_added_modified_removed() {
        let d = compute("a\nb\nc\nd\n", "a\nB\nc\nx\ny\n");
        assert_eq!(d.marks[0], 0);
        assert_eq!(d.marks[1], 2); // b -> B
        assert_eq!(d.marks[3], 2); // d -> x
        assert_eq!(d.marks[4], 1); // y is new
        let d = compute("a\nb\nc\n", "a\nc\n");
        assert_eq!(d.removed, vec![1]);
    }
}
