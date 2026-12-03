use crate::egraph::{EGraph, ENode, Id};
use crate::expr::Expr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CostModel {
    pub constant: u64,
    pub variable: u64,
    pub add: u64,
    pub multiply: u64,
    pub negate: u64,
}

impl Default for CostModel {
    fn default() -> Self {
        Self {
            constant: 1,
            variable: 1,
            add: 1,
            multiply: 2,
            negate: 1,
        }
    }
}

impl CostModel {
    pub fn validate(self) -> Result<Self, ExtractError> {
        if [
            self.constant,
            self.variable,
            self.add,
            self.multiply,
            self.negate,
        ]
        .into_iter()
        .any(|cost| cost == 0)
        {
            Err(ExtractError::NonPositiveCost)
        } else {
            Ok(self)
        }
    }

    fn node_cost(self, node: &ENode, child_costs: &[u64]) -> Option<u64> {
        let (base, children) = match node {
            ENode::Const(_) => return Some(self.constant),
            ENode::Var(_) => return Some(self.variable),
            ENode::Add(_, _) => (self.add, 2),
            ENode::Mul(_, _) => (self.multiply, 2),
            ENode::Neg(_) => (self.negate, 1),
        };
        if child_costs.len() != children {
            return None;
        }
        child_costs
            .iter()
            .try_fold(base, |sum, value| sum.checked_add(*value))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Extracted {
    pub expr: Expr,
    pub cost: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExtractError {
    NonPositiveCost,
    NoFiniteRepresentative,
    CostOverflow,
    CyclicBestChoice,
    FixedPointDidNotConverge,
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonPositiveCost => write!(f, "all extraction costs must be positive"),
            Self::NoFiniteRepresentative => {
                write!(f, "e-class has no finite acyclic representative")
            }
            Self::CostOverflow => write!(f, "extraction cost overflowed u64"),
            Self::CyclicBestChoice => write!(f, "best-node choices contain a cycle"),
            Self::FixedPointDidNotConverge => {
                write!(f, "extraction cost fixed point did not converge")
            }
        }
    }
}

impl std::error::Error for ExtractError {}

#[derive(Clone)]
struct Choice {
    cost: u64,
    node: ENode,
}

/// Finds minimum positive-cost representatives by monotone relaxation. A
/// class becomes finite only through an acyclic derivation from a leaf; a
/// cycle alone can never create a finite starting cost.
pub fn extract(graph: &EGraph, root: Id, costs: CostModel) -> Result<Extracted, ExtractError> {
    let costs = costs.validate()?;
    let roots = graph.roots();
    let mut best: Vec<Option<Choice>> = vec![None; roots.iter().copied().max().unwrap_or(0) + 1];
    // IDs are dense and stable; reserve space for classes that were unioned away too.
    let max_id = graph.roots().into_iter().max().unwrap_or(0);
    if best.len() <= max_id {
        best.resize(max_id + 1, None);
    }

    let mut converged = false;
    for _ in 0..=roots.len() {
        let mut next = best.clone();
        let mut changed = false;
        for class in &roots {
            for node in graph.nodes(*class) {
                let children = child_ids(&node);
                let mut child_costs = Vec::with_capacity(children.len());
                let mut possible = true;
                for child in children {
                    match &best[graph.find(child)] {
                        Some(choice) => child_costs.push(choice.cost),
                        None => {
                            possible = false;
                            break;
                        }
                    }
                }
                if !possible {
                    continue;
                }
                let Some(candidate_cost) = costs.node_cost(&node, &child_costs) else {
                    return Err(ExtractError::CostOverflow);
                };
                let slot = &mut next[*class];
                if slot.as_ref().is_none_or(|old| candidate_cost < old.cost) {
                    *slot = Some(Choice {
                        cost: candidate_cost,
                        node,
                    });
                    changed = true;
                }
            }
        }
        best = next;
        if !changed {
            converged = true;
            break;
        }
    }
    if !converged {
        return Err(ExtractError::FixedPointDidNotConverge);
    }
    let root = graph.find(root);
    let cost = best[root]
        .as_ref()
        .ok_or(ExtractError::NoFiniteRepresentative)?
        .cost;
    let expr = reconstruct(graph, root, &best, &mut Vec::new())?;
    let actual_cost = expression_cost(&expr, costs)?;
    if actual_cost != cost {
        return Err(ExtractError::CyclicBestChoice);
    }
    Ok(Extracted { expr, cost })
}

fn child_ids(node: &ENode) -> Vec<Id> {
    match node {
        ENode::Add(a, b) | ENode::Mul(a, b) => vec![*a, *b],
        ENode::Neg(a) => vec![*a],
        ENode::Const(_) | ENode::Var(_) => Vec::new(),
    }
}

fn reconstruct(
    graph: &EGraph,
    class: Id,
    best: &[Option<Choice>],
    visiting: &mut Vec<Id>,
) -> Result<Expr, ExtractError> {
    let class = graph.find(class);
    if visiting.contains(&class) {
        return Err(ExtractError::CyclicBestChoice);
    }
    visiting.push(class);
    let node = &best[class]
        .as_ref()
        .ok_or(ExtractError::NoFiniteRepresentative)?
        .node;
    let expr = match node {
        ENode::Const(value) => Expr::Const(*value),
        ENode::Var(name) => Expr::Var(name.clone()),
        ENode::Add(left, right) => Expr::Add(
            Box::new(reconstruct(graph, *left, best, visiting)?),
            Box::new(reconstruct(graph, *right, best, visiting)?),
        ),
        ENode::Mul(left, right) => Expr::Mul(
            Box::new(reconstruct(graph, *left, best, visiting)?),
            Box::new(reconstruct(graph, *right, best, visiting)?),
        ),
        ENode::Neg(inner) => Expr::Neg(Box::new(reconstruct(graph, *inner, best, visiting)?)),
    };
    visiting.pop();
    Ok(expr)
}

pub fn expression_cost(expr: &Expr, costs: CostModel) -> Result<u64, ExtractError> {
    let costs = costs.validate()?;
    let recurse = |child: &Expr| expression_cost(child, costs);
    let base = match expr {
        Expr::Const(_) => return Ok(costs.constant),
        Expr::Var(_) => return Ok(costs.variable),
        Expr::Add(left, right) => costs
            .add
            .checked_add(recurse(left)?)
            .and_then(|sum| sum.checked_add(recurse(right).ok()?)),
        Expr::Mul(left, right) => costs
            .multiply
            .checked_add(recurse(left)?)
            .and_then(|sum| sum.checked_add(recurse(right).ok()?)),
        Expr::Neg(inner) => costs.negate.checked_add(recurse(inner)?),
    };
    base.ok_or(ExtractError::CostOverflow)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rewrite::{saturate, Limits};

    #[test]
    fn extraction_uses_positive_costs_and_avoids_cycles() {
        let expr = Expr::Add(Box::new(Expr::Var("x".into())), Box::new(Expr::Const(0)));
        let mut graph = EGraph::default();
        let root = graph.add_expr(&expr).unwrap();
        let saturation = saturate(&mut graph, root, Limits::default());
        assert_eq!(saturation.reason, crate::rewrite::StopReason::Saturated);
        let extracted = extract(&graph, root, CostModel::default()).unwrap();
        assert_eq!(extracted.expr, Expr::Var("x".into()));
        assert!(extracted.cost <= expression_cost(&expr, CostModel::default()).unwrap());
        assert_eq!(
            extract(
                &graph,
                root,
                CostModel {
                    add: 0,
                    ..Default::default()
                }
            ),
            Err(ExtractError::NonPositiveCost)
        );
    }

    #[test]
    fn positive_costs_keep_recursive_eclass_alternatives_out_of_the_extraction() {
        let mut graph = EGraph::default();
        let leaf = graph.add_enode(ENode::Var("x".into())).unwrap();
        let recursive = graph.add_enode(ENode::Add(leaf, leaf)).unwrap();
        graph.union(leaf, recursive);
        graph.rebuild();
        let costs = CostModel {
            variable: 5,
            add: 1,
            ..CostModel::default()
        };
        let result = extract(&graph, leaf, costs).unwrap();
        assert_eq!(result.expr, Expr::Var("x".into()));
        assert_eq!(result.cost, 5);
    }
}
