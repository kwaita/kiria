//! Tabs that are not files: diffs now, terminals next.

use crate::diffview::DiffView;
use crate::merge::MergeView;
use crate::terminal::Terminal;

pub enum Panel {
    Diff(DiffView),
    Merge(MergeView),
    Term(Terminal),
}

impl Panel {
    pub fn id(&self) -> u64 {
        match self {
            Panel::Diff(d) => d.id,
            Panel::Merge(m) => m.id,
            Panel::Term(t) => t.id,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Panel::Diff(d) => d.title.clone(),
            Panel::Merge(m) => m.title.clone(),
            Panel::Term(t) => t.title.clone(),
        }
    }

    pub fn icon(&self) -> &'static str {
        match self {
            Panel::Diff(_) => "difference",
            Panel::Merge(_) => "merge_type",
            Panel::Term(_) => "terminal",
        }
    }
}
