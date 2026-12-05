use super::tabs::{next_id, Id};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
pub(super) enum Axis {
    Row,
    Column,
}

pub(super) struct Pane {
    pub id: Id,
    pub session: Option<Id>,
    pub query: String,
}

impl Pane {
    fn new(session: Option<Id>) -> Self {
        Self {
            id: next_id(),
            session,
            query: String::new(),
        }
    }
}

pub(super) enum Node {
    Pane(Pane),
    Split {
        id: Id,
        axis: Axis,
        children: Vec<(f32, Node)>,
    },
}

impl Node {
    fn branch(axis: Axis, nodes: impl IntoIterator<Item = Self>) -> Self {
        let mut children: Vec<_> = nodes.into_iter().map(|node| (1., node)).collect();
        if children.len() == 1 {
            return children.pop().expect("one child").1;
        }
        Self::Split {
            id: next_id(),
            axis,
            children,
        }
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        let mut stack = vec![self];
        std::iter::from_fn(move || {
            while let Some(node) = stack.pop() {
                match node {
                    Self::Pane(pane) => return Some(pane),
                    Self::Split { children, .. } => {
                        stack.extend(children.iter().rev().map(|(_, node)| node))
                    }
                }
            }
            None
        })
    }

    pub fn pane_mut(&mut self, id: Id) -> Option<&mut Pane> {
        match self {
            Self::Pane(pane) => (pane.id == id).then_some(pane),
            Self::Split { children, .. } => {
                children.iter_mut().find_map(|(_, node)| node.pane_mut(id))
            }
        }
    }

    fn split(&mut self, target: Id, axis: Axis) -> Option<Id> {
        match self {
            Self::Pane(pane) if pane.id == target && pane.session.is_some() => {
                let empty = Pane::new(None);
                let next = empty.id;
                let filled = Pane {
                    id: pane.id,
                    session: pane.session,
                    query: std::mem::take(&mut pane.query),
                };
                *self = Self::branch(axis, [Self::Pane(filled), Self::Pane(empty)]);
                Some(next)
            }
            Self::Pane(_) => None,
            Self::Split {
                axis: existing,
                children,
                ..
            } => {
                if *existing == axis {
                    if let Some(position) = children.iter().position(|(_, node)| matches!(node, Self::Pane(pane) if pane.id == target && pane.session.is_some())) {
                        let empty = Pane::new(None);
                        let next = empty.id;
                        children[position].0 *= 0.5;
                        children.insert(position + 1, (children[position].0, Self::Pane(empty)));
                        return Some(next);
                    }
                }
                children
                    .iter_mut()
                    .find_map(|(_, node)| node.split(target, axis))
            }
        }
    }

    fn remove(&mut self, target: Id) -> bool {
        let Self::Split { children, .. } = self else {
            return false;
        };
        if let Some(index) = children
            .iter()
            .position(|(_, node)| matches!(node, Self::Pane(pane) if pane.id == target))
        {
            children.remove(index);
            if children.len() == 1 {
                *self = children.pop().expect("one child").1;
            }
            true
        } else {
            children.iter_mut().any(|(_, node)| node.remove(target))
        }
    }

    pub fn even(&mut self) {
        if let Self::Split { children, .. } = self {
            for (weight, node) in children {
                *weight = 1.;
                node.even();
            }
        }
    }

    pub fn resize(&mut self, target: Id, divider: usize, delta: f32, usable: f32) -> bool {
        let Self::Split { id, children, .. } = self else {
            return false;
        };
        if *id != target {
            return children
                .iter_mut()
                .any(|(_, node)| node.resize(target, divider, delta, usable));
        }
        if usable <= 0. || divider + 1 >= children.len() {
            return false;
        }
        let total: f32 = children.iter().map(|(weight, _)| weight).sum();
        let left = children[divider].0;
        let right = children[divider + 1].0;
        let available = left + right;
        let minimum = (72. * total / usable).min(available * 0.5);
        let next = (left + delta * total / usable).clamp(minimum, available - minimum);
        children[divider].0 = next;
        children[divider + 1].0 = available - next;
        true
    }
}

pub(super) struct Workspace {
    pub root: Node,
    pub focused: Id,
    pub zoomed: bool,
    pub group: Option<String>,
}

impl Workspace {
    pub fn new(session: Id) -> Self {
        Self::from_session(Some(session))
    }

    pub fn from_session(session: Option<Id>) -> Self {
        let first = Pane::new(session);
        Self {
            focused: first.id,
            root: Node::Pane(first),
            zoomed: false,
            group: None,
        }
    }

    pub fn focused(&self) -> &Pane {
        self.root
            .panes()
            .find(|pane| pane.id == self.focused)
            .expect("workspace has a focused pane")
    }

    pub fn split(&mut self, axis: Axis) -> bool {
        if let Some(next) = self.root.split(self.focused, axis) {
            self.focused = next;
            self.zoomed = false;
            true
        } else {
            false
        }
    }

    pub fn close_pane(&mut self, id: Id) -> bool {
        let panes: Vec<_> = self.root.panes().map(|pane| pane.id).collect();
        let Some(index) = panes.iter().position(|&pane| pane == id) else {
            return false;
        };
        if !self.root.remove(id) {
            return false;
        }
        if self.focused == id {
            self.focused = panes
                .get(index + 1)
                .or_else(|| index.checked_sub(1).and_then(|i| panes.get(i)))
                .copied()
                .expect("more than one pane");
            self.zoomed = false;
        }
        true
    }

    pub fn cycle(&mut self, delta: isize) {
        let panes: Vec<_> = self.root.panes().map(|pane| pane.id).collect();
        let index = panes
            .iter()
            .position(|&id| id == self.focused)
            .expect("focused pane") as isize;
        self.focused = panes[(index + delta).rem_euclid(panes.len() as isize) as usize];
    }

    pub fn arrange(&mut self, count: usize) -> Vec<Id> {
        let count = count.max(1);
        let keep = self.focused().session;
        let sessions: Vec<_> = self.root.panes().filter_map(|pane| pane.session).collect();
        let columns = match count {
            4 => 2,
            6 => 3,
            8 | 12 => 4,
            count => (count as f32).sqrt().ceil() as usize,
        };
        let columns = if count == 3 { 3 } else { columns };
        self.root = Node::branch(
            Axis::Column,
            (0..count).step_by(columns).map(|start| {
                Node::branch(
                    Axis::Row,
                    (start..(start + columns).min(count))
                        .map(|index| Node::Pane(Pane::new(sessions.get(index).copied()))),
                )
            }),
        );
        let mut panes = self.root.panes();
        let first = panes.next().expect("grid has a pane");
        self.focused = if keep.is_some() && first.session != keep {
            panes.find(|pane| pane.session == keep).unwrap_or(first).id
        } else {
            first.id
        };
        self.zoomed = false;
        sessions.into_iter().skip(count).collect()
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum Arrangement {
    Pane(Option<String>),
    Split {
        axis: Axis,
        children: Vec<(f32, Arrangement)>,
    },
}

impl Arrangement {
    pub fn from_workspace(workspace: &Workspace, profile: impl Fn(Id) -> Option<String>) -> Self {
        fn capture(node: &Node, profile: &impl Fn(Id) -> Option<String>) -> Arrangement {
            match node {
                Node::Pane(pane) => Arrangement::Pane(pane.session.and_then(profile)),
                Node::Split { axis, children, .. } => Arrangement::Split {
                    axis: *axis,
                    children: children
                        .iter()
                        .map(|(ratio, child)| (*ratio, capture(child, profile)))
                        .collect(),
                },
            }
        }
        capture(&workspace.root, &profile)
    }

    pub fn restore(self, group: String) -> anyhow::Result<(Workspace, Vec<(Id, String)>)> {
        fn build(arrangement: Arrangement, places: &mut Vec<(Id, String)>) -> anyhow::Result<Node> {
            Ok(match arrangement {
                Arrangement::Pane(profile) => {
                    let pane = Pane::new(None);
                    if let Some(profile) = profile {
                        places.push((pane.id, profile));
                    }
                    Node::Pane(pane)
                }
                Arrangement::Split { axis, children } => {
                    anyhow::ensure!(
                        children.len() >= 2,
                        "A remembered split needs two or more panes."
                    );
                    let children = children
                        .into_iter()
                        .map(|(ratio, arrangement)| {
                            anyhow::ensure!(
                                ratio.is_finite() && ratio > 0.,
                                "Invalid saved split ratio."
                            );
                            Ok((ratio, build(arrangement, places)?))
                        })
                        .collect::<anyhow::Result<_>>()?;
                    Node::Split {
                        id: next_id(),
                        axis,
                        children,
                    }
                }
            })
        }
        let mut places = Vec::new();
        let root = build(self, &mut places)?;
        let focused = root
            .panes()
            .next()
            .expect("arrangement always has a pane")
            .id;
        Ok((
            Workspace {
                root,
                focused,
                zoomed: false,
                group: Some(group),
            },
            places,
        ))
    }
}
