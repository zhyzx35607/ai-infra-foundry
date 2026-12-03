use crate::expr::Expr;
use std::collections::{HashMap, HashSet};

pub type Id = usize;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ENode {
    Const(i64),
    Var(String),
    Add(Id, Id),
    Mul(Id, Id),
    Neg(Id),
}

impl ENode {
    fn children(&self) -> [Option<Id>; 2] {
        match self {
            Self::Add(a, b) | Self::Mul(a, b) => [Some(*a), Some(*b)],
            Self::Neg(a) => [Some(*a), None],
            Self::Const(_) | Self::Var(_) => [None, None],
        }
    }

    fn canonicalized(&self, graph: &EGraph) -> Self {
        match self {
            Self::Add(a, b) => Self::Add(graph.find(*a), graph.find(*b)),
            Self::Mul(a, b) => Self::Mul(graph.find(*a), graph.find(*b)),
            Self::Neg(a) => Self::Neg(graph.find(*a)),
            Self::Const(value) => Self::Const(*value),
            Self::Var(name) => Self::Var(name.clone()),
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ParentRef {
    owner: Id,
    node: ENode,
}

#[derive(Default)]
struct EClass {
    nodes: HashSet<ENode>,
    parents: HashSet<ParentRef>,
}

#[derive(Default)]
pub struct EGraph {
    uf_parent: Vec<Id>,
    uf_rank: Vec<u8>,
    classes: Vec<EClass>,
    memo: HashMap<ENode, Id>,
    dirty: bool,
    revision: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnodeLimit;

impl EGraph {
    pub fn find(&self, mut id: Id) -> Id {
        while self.uf_parent[id] != id {
            id = self.uf_parent[id];
        }
        id
    }

    fn find_mut(&mut self, id: Id) -> Id {
        let root = self.find(id);
        let mut cursor = id;
        while self.uf_parent[cursor] != cursor {
            let next = self.uf_parent[cursor];
            self.uf_parent[cursor] = root;
            cursor = next;
        }
        root
    }

    pub fn roots(&self) -> Vec<Id> {
        (0..self.classes.len())
            .filter(|id| self.find(*id) == *id)
            .collect()
    }

    pub fn nodes(&self, id: Id) -> Vec<ENode> {
        self.classes[self.find(id)].nodes.iter().cloned().collect()
    }

    pub fn enode_count(&self) -> usize {
        self.classes
            .iter()
            .enumerate()
            .filter(|(id, _)| self.find(*id) == *id)
            .map(|(_, class)| class.nodes.len())
            .sum()
    }

    pub fn eclass_count(&self) -> usize {
        self.roots().len()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn add_expr(&mut self, expr: &Expr) -> Result<Id, EnodeLimit> {
        self.add_expr_limited(expr, None)
    }

    pub fn add_expr_limited(
        &mut self,
        expr: &Expr,
        max_enodes: Option<usize>,
    ) -> Result<Id, EnodeLimit> {
        let node = match expr {
            Expr::Const(value) => ENode::Const(*value),
            Expr::Var(name) => ENode::Var(name.clone()),
            Expr::Add(left, right) => {
                let left = self.add_expr_limited(left, max_enodes)?;
                let right = self.add_expr_limited(right, max_enodes)?;
                ENode::Add(left, right)
            }
            Expr::Mul(left, right) => {
                let left = self.add_expr_limited(left, max_enodes)?;
                let right = self.add_expr_limited(right, max_enodes)?;
                ENode::Mul(left, right)
            }
            Expr::Neg(inner) => ENode::Neg(self.add_expr_limited(inner, max_enodes)?),
        };
        self.add_enode_limited(node, max_enodes).map(|(id, _)| id)
    }

    pub fn add_enode(&mut self, node: ENode) -> Result<Id, EnodeLimit> {
        self.add_enode_limited(node, None).map(|(id, _)| id)
    }

    pub fn add_enode_limited(
        &mut self,
        node: ENode,
        max_enodes: Option<usize>,
    ) -> Result<(Id, bool), EnodeLimit> {
        if self.dirty {
            self.rebuild();
        }
        let node = node.canonicalized(self);
        if let Some(id) = self.memo.get(&node) {
            return Ok((self.find(*id), false));
        }
        if max_enodes.is_some_and(|limit| self.enode_count() >= limit) {
            return Err(EnodeLimit);
        }

        let id = self.classes.len();
        self.uf_parent.push(id);
        self.uf_rank.push(0);
        let mut class = EClass::default();
        class.nodes.insert(node.clone());
        self.classes.push(class);
        self.memo.insert(node.clone(), id);
        for child in node.children().into_iter().flatten() {
            let child = self.find(child);
            self.classes[child].parents.insert(ParentRef {
                owner: id,
                node: node.clone(),
            });
        }
        self.revision = self.revision.wrapping_add(1);
        Ok((id, true))
    }

    pub fn union(&mut self, left: Id, right: Id) -> bool {
        let mut left = self.find_mut(left);
        let mut right = self.find_mut(right);
        if left == right {
            return false;
        }
        if self.uf_rank[left] < self.uf_rank[right] {
            std::mem::swap(&mut left, &mut right);
        }
        self.uf_parent[right] = left;
        if self.uf_rank[left] == self.uf_rank[right] {
            self.uf_rank[left] = self.uf_rank[left].saturating_add(1);
        }
        let losing = std::mem::take(&mut self.classes[right]);
        self.classes[left].nodes.extend(losing.nodes);
        self.classes[left].parents.extend(losing.parents);
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// Canonicalizes child ids, hash-conses equal nodes, and merges classes that
    /// became congruent after earlier unions. Parent-use lists are rebuilt from
    /// the canonical nodes so later merges retain complete use information.
    pub fn rebuild(&mut self) {
        loop {
            let entries: Vec<(Id, ENode)> = self
                .roots()
                .into_iter()
                .flat_map(|root| {
                    self.classes[root]
                        .nodes
                        .iter()
                        .map(move |node| (root, node.clone()))
                })
                .map(|(root, node)| (root, node.canonicalized(self)))
                .collect();

            let mut seen = HashMap::<ENode, Id>::new();
            let mut collision = None;
            for (root, node) in entries {
                let root = self.find(root);
                if let Some(previous) = seen.get(&node).copied() {
                    let previous = self.find(previous);
                    if previous != root {
                        collision = Some((previous, root));
                        break;
                    }
                } else {
                    seen.insert(node, root);
                }
            }
            if let Some((left, right)) = collision {
                self.union(left, right);
                continue;
            }

            let roots = self.roots();
            let mut canonical_nodes = vec![HashSet::new(); self.classes.len()];
            for (root, node) in self
                .roots()
                .into_iter()
                .flat_map(|root| {
                    self.classes[root]
                        .nodes
                        .iter()
                        .map(move |node| (root, node.clone()))
                })
                .map(|(root, node)| (root, node.canonicalized(self)))
            {
                canonical_nodes[self.find(root)].insert(node);
            }

            for class in &mut self.classes {
                class.nodes.clear();
                class.parents.clear();
            }
            for root in &roots {
                self.classes[*root].nodes = std::mem::take(&mut canonical_nodes[*root]);
            }
            self.memo.clear();
            let root_nodes: Vec<(Id, ENode)> = roots
                .into_iter()
                .flat_map(|root| {
                    self.classes[root]
                        .nodes
                        .iter()
                        .map(move |node| (root, node.clone()))
                })
                .collect();
            for (owner, node) in root_nodes {
                self.memo.insert(node.clone(), owner);
                for child in node.children().into_iter().flatten() {
                    let child = self.find(child);
                    self.classes[child].parents.insert(ParentRef {
                        owner,
                        node: node.clone(),
                    });
                }
            }
            self.dirty = false;
            return;
        }
    }

    pub fn check_consistency(&self) -> Result<(), String> {
        if self.dirty {
            return Err("e-graph needs rebuild".into());
        }
        let mut expected_memo = HashMap::new();
        let mut expected_parents = vec![HashSet::<ParentRef>::new(); self.classes.len()];
        for root in self.roots() {
            for node in &self.classes[root].nodes {
                if node.canonicalized(self) != *node {
                    return Err(format!("noncanonical child id in e-class {root}"));
                }
                if expected_memo.insert(node.clone(), root).is_some() {
                    return Err("duplicate hash-consed node across e-classes".into());
                }
                for child in node.children().into_iter().flatten() {
                    expected_parents[self.find(child)].insert(ParentRef {
                        owner: root,
                        node: node.clone(),
                    });
                }
            }
        }
        if expected_memo != self.memo {
            return Err("memo table does not match canonical e-nodes".into());
        }
        for root in self.roots() {
            if expected_parents[root] != self.classes[root].parents {
                return Err(format!("parent-use list mismatch for e-class {root}"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebuild_restores_congruence_and_parent_tracking() {
        let mut graph = EGraph::default();
        let a = graph.add_enode(ENode::Var("a".into())).unwrap();
        let b = graph.add_enode(ENode::Var("b".into())).unwrap();
        let c = graph.add_enode(ENode::Var("c".into())).unwrap();
        let ab = graph.add_enode(ENode::Add(a, c)).unwrap();
        let bb = graph.add_enode(ENode::Add(b, c)).unwrap();
        assert!(graph.union(a, b));
        graph.rebuild();
        assert_eq!(graph.find(ab), graph.find(bb));
        graph.check_consistency().unwrap();
    }

    #[test]
    fn hash_consing_reuses_nodes_and_limits_new_nodes() {
        let mut graph = EGraph::default();
        let x = graph.add_enode(ENode::Var("x".into())).unwrap();
        assert_eq!(graph.add_enode(ENode::Var("x".into())).unwrap(), x);
        assert!(graph
            .add_enode_limited(ENode::Var("y".into()), Some(1))
            .is_err());
    }
}
