//! Tabs that are not files: diffs now, terminals next.

use crate::diffview::DiffView;
use crate::terminal::Terminal;

pub enum Panel {
    Diff(DiffView),
    Term(Terminal),
}

impl Panel {
    pub fn id(&self) -> u64 {
        match self {
            Panel::Diff(d) => d.id,
            Panel::Term(t) => t.id,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Panel::Diff(d) => d.title.clone(),
            Panel::Term(t) => t.title.clone(),
        }
    }

    pub fn icon(&self) -> &'static str {
        match self {
            Panel::Diff(_) => "difference",
            Panel::Term(_) => "terminal",
        }
    }
}
