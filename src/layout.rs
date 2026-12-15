//! Split-pane layout: a binary tree of panes, each with its own tabs.

pub type PaneId = u64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Doc(u64),
    /// Rendered Markdown preview of a document.
    Preview(u64),
}

impl Tab {
    pub fn doc_id(&self) -> u64 {
        match self {
            Tab::Doc(i) | Tab::Preview(i) => *i,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pane {
    pub id: PaneId,
    pub tabs: Vec<Tab>,
    pub active: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    /// Children side by side.
    Row,
    /// Children stacked.
    Col,
}

#[derive(Clone, Debug)]
pub enum Node {
    Leaf(PaneId),
    Split {
        dir: Dir,
        frac: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Zone {
    Center,
    Left,
    Right,
    Top,
    Bottom,
}

pub struct Layout {
    pub root: Node,
    pub panes: Vec<Pane>,
    pub focused: PaneId,
    next_id: PaneId,
}

impl Default for Layout {
    fn default() -> Self {
        Self::new()
    }
}

impl Layout {
    pub fn new() -> Self {
        Self {
            root: Node::Leaf(1),
            panes: vec![Pane { id: 1, tabs: Vec::new(), active: 0 }],
            focused: 1,
            next_id: 2,
        }
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.panes.iter().find(|p| p.id == id)
    }

    pub fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|p| p.id == id)
    }

    pub fn focused_pane(&self) -> Option<&Pane> {
        self.pane(self.focused)
    }

    /// The tab that is showing in the focused pane.
    pub fn active_tab(&self) -> Option<Tab> {
        let p = self.focused_pane()?;
        p.tabs.get(p.active).copied()
    }

    pub fn find_tab(&self, tab: Tab) -> Option<(PaneId, usize)> {
        self.panes
            .iter()
            .find_map(|p| p.tabs.iter().position(|t| *t == tab).map(|i| (p.id, i)))
    }

    /// Removes `tab` from wherever it is (without pruning).
    fn detach(&mut self, tab: Tab) {
        for p in &mut self.panes {
            if let Some(i) = p.tabs.iter().position(|t| *t == tab) {
                p.tabs.remove(i);
                if p.active > i || p.active >= p.tabs.len() {
                    p.active = p.active.saturating_sub(1).min(p.tabs.len().saturating_sub(1));
                }
            }
        }
    }

    /// Shows `tab` in `pane` (moving it there if it lives elsewhere) and focuses it.
    pub fn show_in(&mut self, pane: PaneId, tab: Tab) {
        if self.find_tab(tab).is_some_and(|(p, _)| p == pane) {
            self.activate_tab(tab);
            return;
        }
        self.detach(tab);
        if let Some(p) = self.pane_mut(pane) {
            p.tabs.push(tab);
            p.active = p.tabs.len() - 1;
            self.focused = pane;
        }
        self.prune();
    }

    /// Focuses the pane holding `tab` and makes it that pane's active tab.
    pub fn activate_tab(&mut self, tab: Tab) -> bool {
        if let Some((pid, i)) = self.find_tab(tab) {
            if let Some(p) = self.pane_mut(pid) {
                p.active = i;
            }
            self.focused = pid;
            true
        } else {
            false
        }
    }

    /// Removes every tab (document and preview) of a document.
    pub fn remove_doc(&mut self, doc_id: u64) {
        self.detach(Tab::Doc(doc_id));
        self.detach(Tab::Preview(doc_id));
        self.prune();
    }

    pub fn remove_tab(&mut self, tab: Tab) {
        self.detach(tab);
        self.prune();
    }

    /// Moves `tab` next to / into `target` according to `zone`.
    pub fn drop_tab(&mut self, target: PaneId, zone: Zone, tab: Tab) {
        if zone == Zone::Center {
            self.show_in(target, tab);
            return;
        }
        // Dragging a pane's only tab onto its own edge changes nothing.
        if let Some((src, _)) = self.find_tab(tab) {
            if src == target && self.pane(src).is_some_and(|p| p.tabs.len() == 1) {
                return;
            }
        }
        self.detach(tab);
        let new_id = self.next_id;
        self.next_id += 1;
        self.panes.push(Pane { id: new_id, tabs: vec![tab], active: 0 });
        let (dir, new_first) = match zone {
            Zone::Left => (Dir::Row, true),
            Zone::Right => (Dir::Row, false),
            Zone::Top => (Dir::Col, true),
            _ => (Dir::Col, false),
        };
        replace_leaf(&mut self.root, target, &mut |old| {
            let (a, b) = if new_first {
                (Node::Leaf(new_id), old)
            } else {
                (old, Node::Leaf(new_id))
            };
            Node::Split { dir, frac: 0.5, a: Box::new(a), b: Box::new(b) }
        });
        self.focused = new_id;
        self.prune();
    }

    /// Drops empty panes (always keeping one).
    fn prune(&mut self) {
        loop {
            let empty: Vec<PaneId> = self
                .panes
                .iter()
                .filter(|p| p.tabs.is_empty())
                .map(|p| p.id)
                .collect();
            if self.panes.len() <= 1 || empty.is_empty() {
                break;
            }
            let id = empty[0];
            remove_leaf(&mut self.root, id);
            self.panes.retain(|p| p.id != id);
        }
        if self.pane(self.focused).is_none() {
            self.focused = self.panes[0].id;
        }
    }
}

fn replace_leaf(node: &mut Node, id: PaneId, f: &mut dyn FnMut(Node) -> Node) -> bool {
    match node {
        Node::Leaf(l) if *l == id => {
            let old = std::mem::replace(node, Node::Leaf(0));
            *node = f(old);
            true
        }
        Node::Leaf(_) => false,
        Node::Split { a, b, .. } => replace_leaf(a, id, f) || replace_leaf(b, id, f),
    }
}

/// Removes a leaf; its sibling takes the parent's place.
fn remove_leaf(node: &mut Node, id: PaneId) -> bool {
    if let Node::Split { a, b, .. } = node {
        if matches!(**a, Node::Leaf(l) if l == id) {
            let sibling = std::mem::replace(&mut **b, Node::Leaf(0));
            *node = sibling;
            return true;
        }
        if matches!(**b, Node::Leaf(l) if l == id) {
            let sibling = std::mem::replace(&mut **a, Node::Leaf(0));
            *node = sibling;
            return true;
        }
        return remove_leaf(a, id) || remove_leaf(b, id);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(n: &Node, out: &mut Vec<PaneId>) {
        match n {
            Node::Leaf(i) => out.push(*i),
            Node::Split { a, b, .. } => {
                leaves(a, out);
                leaves(b, out);
            }
        }
    }

    #[test]
    fn split_move_and_prune() {
        let mut l = Layout::new();
        l.show_in(1, Tab::Doc(10));
        l.show_in(1, Tab::Doc(11));
        l.drop_tab(1, Zone::Right, Tab::Doc(11));
        assert_eq!(l.panes.len(), 2);
        let mut v = vec![];
        leaves(&l.root, &mut v);
        assert_eq!(v, vec![1, 2]);
        assert_eq!(l.focused, 2);
        // Moving the only tab of pane 2 back into pane 1 removes pane 2.
        l.show_in(1, Tab::Doc(11));
        assert_eq!(l.panes.len(), 1);
        assert!(matches!(l.root, Node::Leaf(1)));
        assert_eq!(l.pane(1).unwrap().tabs.len(), 2);
    }

    #[test]
    fn closing_last_doc_empties_layout() {
        let mut l = Layout::new();
        l.show_in(1, Tab::Doc(5));
        l.show_in(1, Tab::Preview(5));
        l.remove_doc(5);
        assert!(l.panes.iter().all(|p| p.tabs.is_empty()));
    }

    #[test]
    fn single_tab_edge_drop_is_noop() {
        let mut l = Layout::new();
        l.show_in(1, Tab::Doc(1));
        l.drop_tab(1, Zone::Left, Tab::Doc(1));
        assert_eq!(l.panes.len(), 1);
    }
}
