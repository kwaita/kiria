//! Split-pane layout: a binary tree of panes, each with its own tabs.

use crate::storage::{SessionNode, SessionTab};

pub type PaneId = u64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Doc(u64),
    /// Rendered Markdown preview of a document.
    Preview(u64),
    /// An image or audio file (the id comes from the same counter as documents).
    Media(u64),
    /// A diff or terminal (see `panel.rs`).
    Panel(u64),
}

impl Tab {
    pub fn doc_id(&self) -> u64 {
        match self {
            Tab::Doc(i) | Tab::Preview(i) | Tab::Media(i) | Tab::Panel(i) => *i,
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

    /// The layout as it is saved in the session. `path_of` names the file of a
    /// tab (`None` for tabs that cannot be restored, e.g. unsaved documents).
    /// Also returns which of the saved panes had focus.
    pub fn to_session(&self, path_of: &dyn Fn(Tab) -> Option<String>) -> Option<(SessionNode, usize)> {
        let mut order = Vec::new();
        let node = self.node_to_session(&self.root, path_of, &mut order)?;
        let focus = order.iter().position(|p| *p == self.focused).unwrap_or(0);
        Some((node, focus))
    }

    fn node_to_session(
        &self,
        n: &Node,
        path_of: &dyn Fn(Tab) -> Option<String>,
        order: &mut Vec<PaneId>,
    ) -> Option<SessionNode> {
        match n {
            Node::Leaf(id) => {
                let p = self.pane(*id)?;
                let mut tabs = Vec::new();
                let mut active = 0;
                for (i, t) in p.tabs.iter().enumerate() {
                    let Some(path) = path_of(*t) else { continue };
                    if i == p.active {
                        active = tabs.len();
                    }
                    tabs.push(match t {
                        Tab::Doc(_) => SessionTab::Doc(path),
                        Tab::Preview(_) => SessionTab::Preview(path),
                        Tab::Media(_) => SessionTab::Media(path),
                        Tab::Panel(_) => continue,
                    });
                }
                if tabs.is_empty() {
                    return None;
                }
                order.push(*id);
                Some(SessionNode::Pane { tabs, active })
            }
            Node::Split { dir, frac, a, b } => {
                let x = self.node_to_session(a, path_of, order);
                let y = self.node_to_session(b, path_of, order);
                match (x, y) {
                    (Some(a), Some(b)) => Some(SessionNode::Split {
                        row: *dir == Dir::Row,
                        frac: *frac,
                        a: Box::new(a),
                        b: Box::new(b),
                    }),
                    (Some(n), None) | (None, Some(n)) => Some(n),
                    (None, None) => None,
                }
            }
        }
    }

    /// Rebuilds a layout from a saved one. `resolve` turns a saved tab back into
    /// a live one (or `None` when its file is gone). Returns `None` if nothing
    /// could be restored.
    pub fn from_session(
        node: &SessionNode,
        focused: usize,
        resolve: &dyn Fn(&SessionTab) -> Option<Tab>,
    ) -> Option<Layout> {
        let mut panes = Vec::new();
        let mut next = 1;
        let root = build(node, &mut panes, &mut next, resolve)?;
        let focus = panes.get(focused.min(panes.len().saturating_sub(1)))?.id;
        Some(Layout { root, panes, focused: focus, next_id: next })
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

fn build(
    n: &SessionNode,
    panes: &mut Vec<Pane>,
    next: &mut PaneId,
    resolve: &dyn Fn(&SessionTab) -> Option<Tab>,
) -> Option<Node> {
    match n {
        SessionNode::Pane { tabs, active } => {
            let mut out = Vec::new();
            let mut act = 0;
            for (i, t) in tabs.iter().enumerate() {
                if let Some(tab) = resolve(t) {
                    if i == *active {
                        act = out.len();
                    }
                    if !out.contains(&tab) {
                        out.push(tab);
                    }
                }
            }
            if out.is_empty() {
                return None;
            }
            let id = *next;
            *next += 1;
            panes.push(Pane { id, tabs: out, active: act });
            Some(Node::Leaf(id))
        }
        SessionNode::Split { row, frac, a, b } => {
            let x = build(a, panes, next, resolve);
            let y = build(b, panes, next, resolve);
            match (x, y) {
                (Some(a), Some(b)) => Some(Node::Split {
                    dir: if *row { Dir::Row } else { Dir::Col },
                    frac: if frac.is_finite() { frac.clamp(0.1, 0.9) } else { 0.5 },
                    a: Box::new(a),
                    b: Box::new(b),
                }),
                (Some(n), None) | (None, Some(n)) => Some(n),
                (None, None) => None,
            }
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
    fn session_roundtrip_keeps_splits_and_focus() {
        let mut l = Layout::new();
        l.show_in(1, Tab::Doc(10));
        l.show_in(1, Tab::Doc(11));
        l.drop_tab(1, Zone::Right, Tab::Doc(11));
        l.drop_tab(2, Zone::Bottom, Tab::Preview(11));
        l.show_in(1, Tab::Doc(12));
        assert_eq!(l.panes.len(), 3);
        let path = |t: Tab| Some(format!("/f{}", t.doc_id()));
        let (saved, focus) = l.to_session(&path).unwrap();
        let json = serde_json::to_string(&saved).unwrap();
        let saved: SessionNode = serde_json::from_str(&json).unwrap();
        let resolve = |t: &SessionTab| match t {
            SessionTab::Doc(p) => Some(Tab::Doc(p[2..].parse().unwrap())),
            SessionTab::Preview(p) => Some(Tab::Preview(p[2..].parse().unwrap())),
            SessionTab::Media(p) => Some(Tab::Media(p[2..].parse().unwrap())),
        };
        let back = Layout::from_session(&saved, focus, &resolve).unwrap();
        assert_eq!(back.panes.len(), 3);
        let shape = |l: &Layout| l.panes.iter().map(|p| p.tabs.clone()).collect::<Vec<_>>();
        assert_eq!(shape(&back), shape(&l));
        assert_eq!(back.focused_pane().unwrap().tabs, l.focused_pane().unwrap().tabs);
        // Tabs that cannot be restored are skipped and empty panes disappear.
        let only10 = |t: &SessionTab| match t {
            SessionTab::Doc(p) if p == "/f10" => Some(Tab::Doc(10)),
            _ => None,
        };
        let one = Layout::from_session(&saved, 0, &only10).unwrap();
        assert_eq!(one.panes.len(), 1);
    }

    fn check_invariants(l: &Layout, what: &str) {
        let mut in_tree = Vec::new();
        leaves(&l.root, &mut in_tree);
        let mut ids: Vec<_> = l.panes.iter().map(|p| p.id).collect();
        in_tree.sort();
        ids.sort();
        assert_eq!(in_tree, ids, "tree and pane list disagree after {what}");
        assert!(l.pane(l.focused).is_some(), "focus on a missing pane after {what}");
        if l.panes.len() > 1 {
            assert!(l.panes.iter().all(|p| !p.tabs.is_empty()), "empty pane left behind after {what}: {:?}", l.panes);
        }
        for p in &l.panes {
            assert!(p.tabs.is_empty() || p.active < p.tabs.len(), "bad active index after {what}");
        }
    }

    #[test]
    fn random_operations_keep_the_layout_consistent() {
        // Tiny deterministic generator so the test needs no extra crate.
        let mut seed = 0x2545F4914F6CDD1Du64;
        let mut rnd = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for round in 0..300 {
            let mut l = Layout::new();
            let mut log = Vec::new();
            for _ in 0..40 {
                let id = rnd(6) + 1;
                let tab = match rnd(4) {
                    0 => Tab::Doc(id),
                    1 => Tab::Preview(id),
                    2 => Tab::Media(id + 10),
                    _ => Tab::Panel(id + 20),
                };
                let pane = l.panes[rnd(l.panes.len() as u64) as usize].id;
                let zone = [Zone::Center, Zone::Left, Zone::Right, Zone::Top, Zone::Bottom][rnd(5) as usize];
                let what = match rnd(5) {
                    0 | 1 => {
                        l.show_in(pane, tab);
                        format!("show_in({pane}, {tab:?})")
                    }
                    2 => {
                        l.drop_tab(pane, zone, tab);
                        format!("drop_tab({pane}, {zone:?}, {tab:?})")
                    }
                    3 => {
                        l.remove_tab(tab);
                        format!("remove_tab({tab:?})")
                    }
                    _ => {
                        l.remove_doc(id);
                        format!("remove_doc({id})")
                    }
                };
                log.push(what.clone());
                check_invariants(&l, &format!("round {round}: {}", log.join(" -> ")));
            }
        }
    }

    #[test]
    fn single_tab_edge_drop_is_noop() {
        let mut l = Layout::new();
        l.show_in(1, Tab::Doc(1));
        l.drop_tab(1, Zone::Left, Tab::Doc(1));
        assert_eq!(l.panes.len(), 1);
    }
}
