use crate::egraph::{EGraph, ENode, Id};
use crate::expr::Expr;
use crate::extract::CostModel;
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_enodes: usize,
    pub max_iterations: usize,
    pub time_limit: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_enodes: 10_000,
            max_iterations: 30,
            time_limit: Duration::from_secs(2),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopReason {
    Saturated,
    NodeLimit,
    IterationLimit,
    TimeLimit,
}

impl std::fmt::Display for StopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Saturated => write!(f, "saturated"),
            Self::NodeLimit => write!(f, "node limit"),
            Self::IterationLimit => write!(f, "iteration limit"),
            Self::TimeLimit => write!(f, "time limit"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Saturation {
    pub reason: StopReason,
    pub iterations: usize,
    pub applications: usize,
    pub enodes: usize,
    pub eclasses: usize,
    pub elapsed: Duration,
}

#[derive(Clone, Debug)]
enum Pattern {
    Var(usize),
    Const(i64),
    Add(Box<Pattern>, Box<Pattern>),
    Mul(Box<Pattern>, Box<Pattern>),
    Neg(Box<Pattern>),
}

type Substitution = [Option<Id>; 3];

#[derive(Clone)]
struct Rewrite {
    lhs: Pattern,
    rhs: Pattern,
}

fn var(index: usize) -> Pattern {
    Pattern::Var(index)
}

fn add(left: Pattern, right: Pattern) -> Pattern {
    Pattern::Add(Box::new(left), Box::new(right))
}

fn mul(left: Pattern, right: Pattern) -> Pattern {
    Pattern::Mul(Box::new(left), Box::new(right))
}

fn neg(inner: Pattern) -> Pattern {
    Pattern::Neg(Box::new(inner))
}

fn rules() -> Vec<Rewrite> {
    let (x, y, z) = (var(0), var(1), var(2));
    vec![
        Rewrite {
            lhs: add(x.clone(), Pattern::Const(0)),
            rhs: x.clone(),
        },
        Rewrite {
            lhs: add(Pattern::Const(0), x.clone()),
            rhs: x.clone(),
        },
        Rewrite {
            lhs: mul(x.clone(), Pattern::Const(1)),
            rhs: x.clone(),
        },
        Rewrite {
            lhs: mul(Pattern::Const(1), x.clone()),
            rhs: x.clone(),
        },
        Rewrite {
            lhs: mul(x.clone(), Pattern::Const(0)),
            rhs: Pattern::Const(0),
        },
        Rewrite {
            lhs: mul(Pattern::Const(0), x.clone()),
            rhs: Pattern::Const(0),
        },
        Rewrite {
            lhs: add(x.clone(), y.clone()),
            rhs: add(y.clone(), x.clone()),
        },
        Rewrite {
            lhs: mul(x.clone(), y.clone()),
            rhs: mul(y.clone(), x.clone()),
        },
        Rewrite {
            lhs: add(add(x.clone(), y.clone()), z.clone()),
            rhs: add(x.clone(), add(y.clone(), z.clone())),
        },
        Rewrite {
            lhs: mul(mul(x.clone(), y.clone()), z.clone()),
            rhs: mul(x.clone(), mul(y.clone(), z.clone())),
        },
        Rewrite {
            lhs: mul(x.clone(), add(y.clone(), z.clone())),
            rhs: add(mul(x.clone(), y.clone()), mul(x.clone(), z.clone())),
        },
        Rewrite {
            lhs: mul(add(x.clone(), y.clone()), z.clone()),
            rhs: add(mul(x.clone(), z.clone()), mul(y.clone(), z.clone())),
        },
        Rewrite {
            lhs: add(mul(x.clone(), y.clone()), mul(x.clone(), z.clone())),
            rhs: mul(x.clone(), add(y.clone(), z.clone())),
        },
        Rewrite {
            lhs: add(mul(x.clone(), z.clone()), mul(y.clone(), z.clone())),
            rhs: mul(add(x.clone(), y.clone()), z.clone()),
        },
        Rewrite {
            lhs: neg(neg(x.clone())),
            rhs: x,
        },
    ]
}

struct MatchContext {
    deadline: Instant,
    expired: bool,
}

impl MatchContext {
    fn check(&mut self) -> bool {
        if Instant::now() >= self.deadline {
            self.expired = true;
            false
        } else {
            true
        }
    }
}

fn match_pattern(
    graph: &EGraph,
    class: Id,
    pattern: &Pattern,
    substitution: Substitution,
    context: &mut MatchContext,
) -> Vec<Substitution> {
    if !context.check() {
        return Vec::new();
    }
    let class = graph.find(class);
    match pattern {
        Pattern::Var(index) => {
            let mut substitution = substitution;
            match substitution[*index] {
                Some(bound) if graph.find(bound) != class => Vec::new(),
                _ => {
                    substitution[*index] = Some(class);
                    vec![substitution]
                }
            }
        }
        Pattern::Const(value) => graph
            .nodes(class)
            .into_iter()
            .any(|node| node == ENode::Const(*value))
            .then_some(substitution)
            .into_iter()
            .collect(),
        Pattern::Add(left, right) | Pattern::Mul(left, right) => {
            let is_add = matches!(pattern, Pattern::Add(_, _));
            let mut matches = Vec::new();
            for node in graph.nodes(class) {
                if !context.check() {
                    break;
                }
                let (a, b) = match (is_add, node) {
                    (true, ENode::Add(a, b)) | (false, ENode::Mul(a, b)) => (a, b),
                    _ => continue,
                };
                for left_match in match_pattern(graph, a, left, substitution, context) {
                    matches.extend(match_pattern(graph, b, right, left_match, context));
                }
            }
            matches
        }
        Pattern::Neg(inner) => {
            let mut matches = Vec::new();
            for node in graph.nodes(class) {
                if !context.check() {
                    break;
                }
                if let ENode::Neg(child) = node {
                    matches.extend(match_pattern(graph, child, inner, substitution, context));
                }
            }
            matches
        }
    }
}

fn instantiate(
    pattern: &Pattern,
    substitution: &Substitution,
    graph: &mut EGraph,
    max_enodes: usize,
) -> Result<Id, ()> {
    let node = match pattern {
        Pattern::Var(index) => return substitution[*index].map(|id| graph.find(id)).ok_or(()),
        Pattern::Const(value) => ENode::Const(*value),
        Pattern::Add(left, right) => {
            let left = instantiate(left, substitution, graph, max_enodes)?;
            let right = instantiate(right, substitution, graph, max_enodes)?;
            ENode::Add(left, right)
        }
        Pattern::Mul(left, right) => {
            let left = instantiate(left, substitution, graph, max_enodes)?;
            let right = instantiate(right, substitution, graph, max_enodes)?;
            ENode::Mul(left, right)
        }
        Pattern::Neg(inner) => ENode::Neg(instantiate(inner, substitution, graph, max_enodes)?),
    };
    graph
        .add_enode_limited(node, Some(max_enodes))
        .map(|(id, _)| id)
        .map_err(|_| ())
}

fn fold_constants(
    graph: &mut EGraph,
    max_enodes: usize,
    deadline: Instant,
) -> Result<usize, StopReason> {
    let mut pending = Vec::new();
    let mut pending_seen = HashSet::<(Id, i64)>::new();
    let roots = graph.roots();
    for root in roots {
        let nodes = graph.nodes(root);
        for node in nodes {
            if Instant::now() >= deadline {
                return Err(StopReason::TimeLimit);
            }
            match node {
                ENode::Add(left, right) => {
                    let left_values = constants(graph, left);
                    let right_values = constants(graph, right);
                    for left in left_values {
                        for right in &right_values {
                            fold_into_class(
                                graph,
                                root,
                                left.wrapping_add(*right),
                                max_enodes,
                                deadline,
                                &mut pending,
                                &mut pending_seen,
                            )?;
                        }
                    }
                }
                ENode::Mul(left, right) => {
                    let left_values = constants(graph, left);
                    let right_values = constants(graph, right);
                    for left in left_values {
                        for right in &right_values {
                            fold_into_class(
                                graph,
                                root,
                                left.wrapping_mul(*right),
                                max_enodes,
                                deadline,
                                &mut pending,
                                &mut pending_seen,
                            )?;
                        }
                    }
                }
                ENode::Neg(inner) => {
                    for value in constants(graph, inner) {
                        fold_into_class(
                            graph,
                            root,
                            value.wrapping_neg(),
                            max_enodes,
                            deadline,
                            &mut pending,
                            &mut pending_seen,
                        )?;
                    }
                }
                ENode::Const(_) | ENode::Var(_) => {}
            }
        }
    }
    let applications = pending
        .into_iter()
        .filter(|(root, constant)| graph.union(*root, *constant))
        .count();
    Ok(applications)
}

fn fold_into_class(
    graph: &mut EGraph,
    root: Id,
    value: i64,
    max_enodes: usize,
    deadline: Instant,
    pending: &mut Vec<(Id, Id)>,
    seen: &mut HashSet<(Id, i64)>,
) -> Result<(), StopReason> {
    if Instant::now() >= deadline {
        return Err(StopReason::TimeLimit);
    }
    if !seen.insert((graph.find(root), value)) {
        return Ok(());
    }
    let constant = graph
        .add_enode_limited(ENode::Const(value), Some(max_enodes))
        .map_err(|_| StopReason::NodeLimit)?
        .0;
    pending.push((root, constant));
    Ok(())
}

fn constants(graph: &EGraph, class: Id) -> Vec<i64> {
    graph
        .nodes(class)
        .into_iter()
        .filter_map(|node| match node {
            ENode::Const(value) => Some(value),
            _ => None,
        })
        .collect()
}

/// Runs equality saturation until a fixed point or the first configured bound.
pub fn saturate(graph: &mut EGraph, root: Id, limits: Limits) -> Saturation {
    let start = Instant::now();
    let deadline = start.checked_add(limits.time_limit).unwrap_or(start);
    let mut result = Saturation {
        reason: StopReason::Saturated,
        iterations: 0,
        applications: 0,
        enodes: graph.enode_count(),
        eclasses: graph.eclass_count(),
        elapsed: Duration::ZERO,
    };
    graph.rebuild();
    if graph.enode_count() > limits.max_enodes {
        result.reason = StopReason::NodeLimit;
        result.enodes = graph.enode_count();
        result.eclasses = graph.eclass_count();
        result.elapsed = start.elapsed();
        return result;
    }
    let rewrite_rules = rules();

    for iteration in 0..limits.max_iterations {
        if Instant::now() >= deadline {
            result.reason = StopReason::TimeLimit;
            break;
        }
        result.iterations = iteration + 1;
        let revision_before = graph.revision();
        match fold_constants(graph, limits.max_enodes, deadline) {
            Ok(count) => result.applications += count,
            Err(reason) => {
                result.reason = reason;
                break;
            }
        }

        'rules: for rewrite in &rewrite_rules {
            let mut pending = Vec::new();
            for class in graph.roots() {
                if Instant::now() >= deadline {
                    result.reason = StopReason::TimeLimit;
                    break 'rules;
                }
                let mut context = MatchContext {
                    deadline,
                    expired: false,
                };
                let matches = match_pattern(graph, class, &rewrite.lhs, [None; 3], &mut context);
                if context.expired {
                    result.reason = StopReason::TimeLimit;
                    break 'rules;
                }
                let mut unique = HashSet::new();
                for substitution in matches {
                    if !unique.insert(substitution) {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        result.reason = StopReason::TimeLimit;
                        break 'rules;
                    }
                    let right =
                        match instantiate(&rewrite.rhs, &substitution, graph, limits.max_enodes) {
                            Ok(id) => id,
                            Err(()) => {
                                result.reason = StopReason::NodeLimit;
                                break 'rules;
                            }
                        };
                    pending.push((class, right));
                }
            }
            result.applications += pending
                .into_iter()
                .filter(|(class, right)| graph.union(*class, *right))
                .count();
        }

        graph.rebuild();
        if result.reason != StopReason::Saturated {
            break;
        }
        if Instant::now() >= deadline {
            result.reason = StopReason::TimeLimit;
            break;
        }
        if graph.revision() == revision_before {
            result.reason = StopReason::Saturated;
            break;
        }
        if iteration + 1 == limits.max_iterations {
            result.reason = StopReason::IterationLimit;
        }
    }
    if limits.max_iterations == 0 && result.reason == StopReason::Saturated {
        result.reason = if Instant::now() >= deadline {
            StopReason::TimeLimit
        } else {
            StopReason::IterationLimit
        };
    }

    graph.rebuild();
    let _ = graph.find(root);
    result.enodes = graph.enode_count();
    result.eclasses = graph.eclass_count();
    result.elapsed = start.elapsed();
    result
}

pub fn optimize(
    expr: &Expr,
    costs: CostModel,
    limits: Limits,
) -> Result<(EGraph, Id, Saturation), String> {
    costs.validate().map_err(|error| error.to_string())?;
    let mut graph = EGraph::default();
    let root = graph
        .add_expr_limited(expr, Some(limits.max_enodes))
        .map_err(|_| "original expression exceeds the e-node limit".to_string())?;
    graph.rebuild();
    let saturation = saturate(&mut graph, root, limits);
    Ok((graph, root, saturation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{extract, CostModel};
    use std::collections::HashMap;

    fn parse(text: &str) -> Expr {
        Expr::parse(text).unwrap()
    }

    #[test]
    fn wrapping_constant_folding_and_distributivity_preserve_values() {
        let source = parse("(x + 0) * (2 + 3)");
        let (graph, root, stats) =
            optimize(&source, CostModel::default(), Limits::default()).unwrap();
        assert!(matches!(
            stats.reason,
            StopReason::Saturated
                | StopReason::NodeLimit
                | StopReason::IterationLimit
                | StopReason::TimeLimit
        ));
        assert!(stats.enodes <= Limits::default().max_enodes);
        graph.check_consistency().unwrap();
        let output = extract(&graph, root, CostModel::default()).unwrap();
        for value in [i64::MIN, -1, 0, 1, i64::MAX] {
            let vars = HashMap::from([("x".into(), value)]);
            assert_eq!(source.eval(&vars), output.expr.eval(&vars));
        }
    }

    #[test]
    fn each_scheduler_bound_has_an_explicit_reason() {
        let expr = parse("(x + y) * (z + 1)");
        let (mut graph, root) = {
            let mut graph = EGraph::default();
            let root = graph.add_expr(&expr).unwrap();
            (graph, root)
        };
        assert_eq!(
            saturate(
                &mut graph,
                root,
                Limits {
                    max_enodes: 1,
                    ..Limits::default()
                }
            )
            .reason,
            StopReason::NodeLimit
        );

        let mut graph = EGraph::default();
        let root = graph.add_expr(&expr).unwrap();
        assert_eq!(
            saturate(
                &mut graph,
                root,
                Limits {
                    max_iterations: 0,
                    ..Limits::default()
                }
            )
            .reason,
            StopReason::IterationLimit
        );

        let mut graph = EGraph::default();
        let root = graph.add_expr(&expr).unwrap();
        assert_eq!(
            saturate(
                &mut graph,
                root,
                Limits {
                    time_limit: Duration::ZERO,
                    ..Limits::default()
                }
            )
            .reason,
            StopReason::TimeLimit
        );
    }
}
