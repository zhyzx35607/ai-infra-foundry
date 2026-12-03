use crate::diagnostic::{Diagnostic, DiagnosticCode};
use crate::ir::Dim;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    pub rule: String,
}

impl Provenance {
    pub fn new(node: Option<String>, op: Option<String>, rule: impl Into<String>) -> Self {
        Self {
            node,
            op,
            rule: rule.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConstraintKind {
    Equal {
        left: Dim,
        right: Dim,
    },
    Divisible {
        value: Dim,
        divisor: u64,
    },
    Rank {
        value: String,
        min: u32,
        max: Option<u32>,
    },
    Broadcastable {
        left: Dim,
        right: Dim,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Constraint {
    #[serde(flatten)]
    pub kind: ConstraintKind,
    pub provenance: Provenance,
}

impl Constraint {
    pub fn new(kind: ConstraintKind, provenance: Provenance) -> Self {
        Self { kind, provenance }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolveResult {
    pub substitutions: BTreeMap<String, Dim>,
    pub unresolved: Vec<Constraint>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Default)]
pub struct ConstraintSolver {
    constraints: Vec<Constraint>,
    ranks: BTreeMap<String, (u32, Provenance)>,
}

impl ConstraintSolver {
    pub fn add(&mut self, constraint: Constraint) {
        self.constraints.push(constraint);
    }

    pub fn add_all(&mut self, constraints: impl IntoIterator<Item = Constraint>) {
        self.constraints.extend(constraints);
    }

    pub fn set_rank(&mut self, value: impl Into<String>, rank: u32, provenance: Provenance) {
        self.ranks.insert(value.into(), (rank, provenance));
    }

    pub fn constraints(&self) -> &[Constraint] {
        &self.constraints
    }

    pub fn solve(&self) -> SolveResult {
        let mut parent = BTreeMap::<String, String>::new();
        let mut bindings = BTreeMap::<String, (u64, Provenance)>::new();
        let mut unresolved = Vec::new();
        let mut diagnostics = Vec::new();
        let mut seen_diagnostics = BTreeSet::new();

        for constraint in &self.constraints {
            if let ConstraintKind::Equal { left, right } = &constraint.kind {
                unify_dims(
                    left,
                    right,
                    &constraint.provenance,
                    &mut parent,
                    &mut bindings,
                    &mut diagnostics,
                    &mut seen_diagnostics,
                );
            }
        }
        let roots: Vec<String> = parent.keys().cloned().collect();
        for symbol in roots {
            let _ = find_root(&symbol, &mut parent);
        }
        let mut substitutions = BTreeMap::new();
        let symbols: Vec<String> = parent.keys().cloned().collect();
        for symbol in symbols {
            let root = find_root(&symbol, &mut parent);
            if let Some((value, _)) = bindings.get(&root) {
                substitutions.insert(symbol, Dim::Known(*value));
            } else if root != symbol {
                substitutions.insert(symbol, Dim::Symbol(root));
            }
        }

        for constraint in &self.constraints {
            match &constraint.kind {
                ConstraintKind::Equal { left, right } => {
                    if !equality_settled(left, right, &mut parent, &bindings)
                        && !equality_conflicts(left, right, &mut parent, &bindings)
                    {
                        push_unique(&mut unresolved, constraint.clone());
                    }
                }
                ConstraintKind::Divisible { value, divisor } => {
                    if *divisor == 0 {
                        push_diag(
                            &mut diagnostics,
                            &mut seen_diagnostics,
                            Diagnostic::new(
                                DiagnosticCode::ConstraintConflict,
                                constraint.provenance.node.clone(),
                                format!(
                                    "divisibility constraint has zero divisor ({})",
                                    constraint.provenance.rule
                                ),
                            ),
                        );
                    } else if *divisor == 1 {
                        // Every integer dimension is divisible by one.
                    } else if let Some(n) = resolve_known(value, &mut parent, &bindings) {
                        if n % divisor != 0 {
                            push_diag(
                                &mut diagnostics,
                                &mut seen_diagnostics,
                                Diagnostic::new(
                                    DiagnosticCode::ConstraintConflict,
                                    constraint.provenance.node.clone(),
                                    format!(
                                        "dimension {n} is not divisible by {divisor} ({})",
                                        constraint.provenance.rule
                                    ),
                                ),
                            );
                        }
                    } else {
                        push_unique(&mut unresolved, constraint.clone());
                    }
                }
                ConstraintKind::Rank { value, min, max } => {
                    if let Some((rank, _)) = self.ranks.get(value) {
                        if rank < min || max.is_some_and(|limit| rank > &limit) {
                            push_diag(&mut diagnostics, &mut seen_diagnostics, Diagnostic::new(
                                DiagnosticCode::ConstraintConflict,
                                constraint.provenance.node.clone(),
                                format!("value `{value}` has rank {rank}, outside required range {min}..{} ({})",
                                    max.map_or_else(|| "∞".to_string(), |x| x.to_string()), constraint.provenance.rule),
                            ));
                        }
                    } else {
                        push_unique(&mut unresolved, constraint.clone());
                    }
                }
                ConstraintKind::Broadcastable { left, right } => {
                    let a = resolve_known(left, &mut parent, &bindings);
                    let b = resolve_known(right, &mut parent, &bindings);
                    if let (Some(a), Some(b)) = (a, b) {
                        if a != b && a != 1 && b != 1 {
                            push_diag(
                                &mut diagnostics,
                                &mut seen_diagnostics,
                                Diagnostic::new(
                                    DiagnosticCode::ConstraintConflict,
                                    constraint.provenance.node.clone(),
                                    format!(
                                        "dimensions {a} and {b} cannot broadcast ({})",
                                        constraint.provenance.rule
                                    ),
                                ),
                            );
                        }
                    } else if is_proven_one(left, &mut parent, &bindings)
                        || is_proven_one(right, &mut parent, &bindings)
                        || dims_equivalent(left, right, &mut parent)
                    {
                        // A known unit dimension or identical symbol proves compatibility.
                    } else {
                        push_unique(&mut unresolved, constraint.clone());
                    }
                }
            }
        }
        unresolved.sort_by_key(|c| serde_json::to_string(c).unwrap_or_default());
        SolveResult {
            substitutions,
            unresolved,
            diagnostics,
        }
    }
}

fn find_root(symbol: &str, parent: &mut BTreeMap<String, String>) -> String {
    let p = parent.get(symbol).cloned().unwrap_or_else(|| {
        parent.insert(symbol.to_string(), symbol.to_string());
        symbol.to_string()
    });
    if p == symbol {
        return p;
    }
    let root = find_root(&p, parent);
    parent.insert(symbol.to_string(), root.clone());
    root
}

fn resolve_known(
    dim: &Dim,
    parent: &mut BTreeMap<String, String>,
    bindings: &BTreeMap<String, (u64, Provenance)>,
) -> Option<u64> {
    match dim {
        Dim::Known(n) => Some(*n),
        Dim::Symbol(s) => {
            let root = find_root(s, parent);
            bindings.get(&root).map(|x| x.0)
        }
        _ => None,
    }
}

fn is_proven_one(
    dim: &Dim,
    parent: &mut BTreeMap<String, String>,
    bindings: &BTreeMap<String, (u64, Provenance)>,
) -> bool {
    resolve_known(dim, parent, bindings) == Some(1)
}

fn dims_equivalent(a: &Dim, b: &Dim, parent: &mut BTreeMap<String, String>) -> bool {
    match (a, b) {
        (Dim::Known(x), Dim::Known(y)) => x == y,
        (Dim::Symbol(x), Dim::Symbol(y)) => find_root(x, parent) == find_root(y, parent),
        (Dim::Expr(_), Dim::Expr(_)) => a == b,
        _ => false,
    }
}

fn unify_dims(
    left: &Dim,
    right: &Dim,
    provenance: &Provenance,
    parent: &mut BTreeMap<String, String>,
    bindings: &mut BTreeMap<String, (u64, Provenance)>,
    diagnostics: &mut Vec<Diagnostic>,
    seen: &mut BTreeSet<String>,
) {
    match (left, right) {
        (Dim::Known(a), Dim::Known(b)) if a != b => push_diag(
            diagnostics,
            seen,
            Diagnostic::new(
                DiagnosticCode::ConstraintConflict,
                provenance.node.clone(),
                format!("conflicting dimensions {a} and {b} ({})", provenance.rule),
            ),
        ),
        (Dim::Symbol(a), Dim::Known(value)) | (Dim::Known(value), Dim::Symbol(a)) => {
            let root = find_root(a, parent);
            if let Some((old, old_source)) = bindings.get(&root) {
                if old != value {
                    push_diag(
                        diagnostics,
                        seen,
                        Diagnostic::new(
                            DiagnosticCode::ConstraintConflict,
                            provenance.node.clone(),
                            format!(
                                "symbol `{a}` is constrained to both {old} ({}) and {value} ({})",
                                old_source.rule, provenance.rule
                            ),
                        ),
                    );
                }
            } else {
                bindings.insert(root, (*value, provenance.clone()));
            }
        }
        (Dim::Symbol(a), Dim::Symbol(b)) => {
            let root_a = find_root(a, parent);
            let root_b = find_root(b, parent);
            if root_a != root_b {
                let (root, child) = if root_a <= root_b {
                    (root_a, root_b)
                } else {
                    (root_b, root_a)
                };
                let a_binding = bindings.remove(&root);
                let b_binding = bindings.remove(&child);
                parent.insert(child.clone(), root.clone());
                match (a_binding, b_binding) {
                    (Some(x), Some(y)) if x.0 != y.0 => {
                        bindings.insert(root.clone(), x.clone());
                        push_diag(diagnostics, seen, Diagnostic::new(
                            DiagnosticCode::ConstraintConflict, provenance.node.clone(),
                            format!("symbols `{a}` and `{b}` have conflicting values {} ({}) and {} ({})",
                                x.0, x.1.rule, y.0, y.1.rule),
                        ));
                    }
                    (Some(x), _) | (_, Some(x)) => {
                        bindings.insert(root, x);
                    }
                    _ => {}
                }
            }
        }
        (Dim::Unknown, _) | (_, Dim::Unknown) | (Dim::Expr(_), _) | (_, Dim::Expr(_)) => {}
        _ => {}
    }
}

fn equality_settled(
    left: &Dim,
    right: &Dim,
    parent: &mut BTreeMap<String, String>,
    bindings: &BTreeMap<String, (u64, Provenance)>,
) -> bool {
    match (left, right) {
        (Dim::Known(a), Dim::Known(b)) => a == b,
        (Dim::Symbol(a), Dim::Symbol(b)) => find_root(a, parent) == find_root(b, parent),
        (Dim::Symbol(_), Dim::Known(_)) | (Dim::Known(_), Dim::Symbol(_)) => {
            resolve_known(left, parent, bindings) == resolve_known(right, parent, bindings)
        }
        (Dim::Expr(_), Dim::Expr(_)) => left == right,
        _ => false,
    }
}

fn equality_conflicts(
    left: &Dim,
    right: &Dim,
    parent: &mut BTreeMap<String, String>,
    bindings: &BTreeMap<String, (u64, Provenance)>,
) -> bool {
    match (left, right) {
        (Dim::Known(a), Dim::Known(b)) => a != b,
        (Dim::Symbol(_), Dim::Known(b)) | (Dim::Known(b), Dim::Symbol(_)) => {
            resolve_known(left, parent, bindings).is_some_and(|a| a != *b)
        }
        (Dim::Symbol(a), Dim::Symbol(b)) => {
            let a = find_root(a, parent);
            let b = find_root(b, parent);
            matches!((bindings.get(&a), bindings.get(&b)), (Some((x, _)), Some((y, _))) if x != y)
        }
        _ => false,
    }
}

fn push_unique(items: &mut Vec<Constraint>, constraint: Constraint) {
    if !items.contains(&constraint) {
        items.push(constraint);
    }
}

fn push_diag(items: &mut Vec<Diagnostic>, seen: &mut BTreeSet<String>, diagnostic: Diagnostic) {
    let key = serde_json::to_string(&diagnostic).unwrap_or_default();
    if seen.insert(key) {
        items.push(diagnostic);
    }
}
