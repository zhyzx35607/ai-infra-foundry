use crate::ast::{Program, Query, Rule, Term};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug)]
pub struct Config {
    /// Maximum number of distinct tuples retained across all predicates.
    pub max_facts: usize,
    /// Maximum number of productive recursive rounds committed per evaluation.
    pub max_iterations: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_facts: 1_000_000,
            max_iterations: 100_000,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Productive recursive rounds committed across all components.
    pub iterations: usize,
    /// Number of complete body substitutions produced across rule-join variants.
    pub rule_work: u64,
    /// Number of completed rule-body substitutions that yielded a head tuple.
    pub tuple_candidates: u64,
    /// Number of distinct tuples added by rules.
    pub derived_facts: usize,
    /// Number of distinct tuples retained, including input facts.
    pub facts: usize,
}

#[derive(Clone, Debug)]
pub struct Evaluation {
    pub relations: BTreeMap<String, BTreeSet<Vec<String>>>,
    pub complete: bool,
    pub reason: Option<String>,
    pub stats: Stats,
}

impl Evaluation {
    fn incomplete(reason: impl Into<String>) -> Self {
        Self {
            relations: BTreeMap::new(),
            complete: false,
            reason: Some(reason.into()),
            stats: Stats::default(),
        }
    }
}

#[derive(Clone, Debug)]
struct Relation {
    arity: usize,
    tuples: BTreeSet<Vec<String>>,
    indexes: Vec<HashMap<String, BTreeSet<Vec<String>>>>,
}

impl Relation {
    fn new(arity: usize) -> Self {
        Self {
            arity,
            tuples: BTreeSet::new(),
            indexes: (0..arity).map(|_| HashMap::new()).collect(),
        }
    }

    fn insert(&mut self, tuple: Vec<String>) -> bool {
        if tuple.len() != self.arity || !self.tuples.insert(tuple.clone()) {
            return false;
        }
        for (column, value) in tuple.iter().enumerate() {
            self.indexes[column]
                .entry(value.clone())
                .or_default()
                .insert(tuple.clone());
        }
        true
    }

    fn matching(&self, constraints: &[Option<String>]) -> Vec<Vec<String>> {
        if constraints.len() != self.arity {
            return Vec::new();
        }

        let mut smallest: Option<&BTreeSet<Vec<String>>> = None;
        for (column, constraint) in constraints.iter().enumerate() {
            if let Some(value) = constraint {
                let Some(rows) = self.indexes[column].get(value) else {
                    return Vec::new();
                };
                if smallest.is_none_or(|current| rows.len() < current.len()) {
                    smallest = Some(rows);
                }
            }
        }

        let candidates: Box<dyn Iterator<Item = &Vec<String>> + '_> = match smallest {
            Some(rows) => Box::new(rows.iter()),
            None => Box::new(self.tuples.iter()),
        };

        candidates
            .filter(|tuple| {
                constraints.iter().enumerate().all(|(column, constraint)| {
                    constraint
                        .as_ref()
                        .is_none_or(|value| tuple[column] == *value)
                })
            })
            .cloned()
            .collect()
    }
}

pub fn evaluate(program: &Program, config: &Config) -> Evaluation {
    let mut arities = BTreeMap::<String, usize>::new();
    for atom in program.facts.iter().chain(
        program
            .rules
            .iter()
            .flat_map(|rule| std::iter::once(&rule.head).chain(rule.body.iter())),
    ) {
        match arities.get(&atom.predicate) {
            Some(arity) if *arity != atom.terms.len() => {
                return Evaluation::incomplete(format!(
                    "predicate {} is used with inconsistent arities",
                    atom.predicate
                ));
            }
            None => {
                arities.insert(atom.predicate.clone(), atom.terms.len());
            }
            _ => {}
        }
    }

    for fact in &program.facts {
        if fact
            .terms
            .iter()
            .any(|term| matches!(term, Term::Variable(_)))
        {
            return Evaluation::incomplete("input facts cannot contain variables");
        }
    }

    for rule in &program.rules {
        let body_variables: BTreeSet<&str> = rule
            .body
            .iter()
            .flat_map(|atom| atom.terms.iter())
            .filter_map(|term| match term {
                Term::Variable(name) => Some(name.as_str()),
                Term::Constant(_) => None,
            })
            .collect();
        if rule.head.terms.iter().any(|term| match term {
            Term::Variable(name) => !body_variables.contains(name.as_str()),
            Term::Constant(_) => false,
        }) {
            return Evaluation::incomplete("rule contains an unsafe head variable");
        }
    }

    let mut relations: BTreeMap<String, Relation> = arities
        .iter()
        .map(|(predicate, arity)| (predicate.clone(), Relation::new(*arity)))
        .collect();
    let mut stats = Stats::default();
    for fact in &program.facts {
        let tuple = fact
            .terms
            .iter()
            .filter_map(|term| match term {
                Term::Constant(value) => Some(value.clone()),
                Term::Variable(_) => None,
            })
            .collect::<Vec<_>>();
        let Some(relation) = relations.get_mut(&fact.predicate) else {
            return Evaluation::incomplete("fact predicate has no relation");
        };
        if !relation.tuples.contains(&tuple) && stats.facts >= config.max_facts {
            return partial_evaluation(
                relations,
                stats,
                format!("fact budget exceeded (max_facts={})", config.max_facts),
            );
        }
        if relation.insert(tuple) {
            stats.facts += 1;
        }
    }

    let (components, component_of) = dependency_components(&arities, &program.rules);
    let component_order = dependency_order(&components, &component_of, &program.rules);

    for component_id in component_order {
        let component = &components[component_id];
        let mut delta = empty_relations_for(component, &relations);
        for predicate in component {
            if let (Some(current), Some(changes)) =
                (relations.get(predicate), delta.get_mut(predicate))
            {
                for tuple in &current.tuples {
                    changes.insert(tuple.clone());
                }
            }
        }

        let mut recursive_rules = Vec::new();
        for rule in &program.rules {
            if !component.contains(&rule.head.predicate) {
                continue;
            }
            let recursive_positions = rule
                .body
                .iter()
                .enumerate()
                .filter_map(|(index, atom)| component.contains(&atom.predicate).then_some(index))
                .collect::<Vec<_>>();
            if recursive_positions.is_empty() {
                let candidates = derive_rule(rule, None, &relations, &mut stats);
                match commit_candidates(
                    rule.head.predicate.as_str(),
                    candidates,
                    &mut relations,
                    &mut delta,
                    &mut stats,
                    config.max_facts,
                ) {
                    Ok(()) => {}
                    Err(reason) => {
                        return partial_evaluation(relations, stats, reason);
                    }
                }
            } else {
                recursive_rules.push((rule, recursive_positions));
            }
        }

        loop {
            if recursive_rules.is_empty()
                || delta.values().all(|relation| relation.tuples.is_empty())
            {
                break;
            }

            let mut candidates_by_predicate = BTreeMap::<String, BTreeSet<Vec<String>>>::new();
            for (rule, positions) in &recursive_rules {
                for position in positions {
                    let candidates =
                        derive_rule(rule, Some((position, &delta)), &relations, &mut stats);
                    candidates_by_predicate
                        .entry(rule.head.predicate.clone())
                        .or_default()
                        .extend(candidates);
                }
            }

            let has_new_facts = candidates_by_predicate
                .iter()
                .any(|(predicate, candidates)| {
                    relations.get(predicate).is_some_and(|relation| {
                        candidates
                            .iter()
                            .any(|tuple| !relation.tuples.contains(tuple))
                    })
                });
            if !has_new_facts {
                break;
            }
            if stats.iterations >= config.max_iterations {
                return partial_evaluation(
                    relations,
                    stats,
                    format!(
                        "iteration budget exceeded (max_iterations={})",
                        config.max_iterations
                    ),
                );
            }

            let mut next_delta = empty_relations_for(component, &relations);
            for (predicate, candidates) in candidates_by_predicate {
                for tuple in candidates {
                    let Some(relation) = relations.get_mut(&predicate) else {
                        return partial_evaluation(
                            relations,
                            stats,
                            format!("missing relation for predicate {predicate}"),
                        );
                    };
                    if !relation.tuples.contains(&tuple) && stats.facts >= config.max_facts {
                        return partial_evaluation(
                            relations,
                            stats,
                            format!("fact budget exceeded (max_facts={})", config.max_facts),
                        );
                    }
                    if relation.insert(tuple.clone()) {
                        stats.facts += 1;
                        stats.derived_facts += 1;
                        if let Some(changes) = next_delta.get_mut(&predicate) {
                            changes.insert(tuple);
                        }
                    }
                }
            }
            stats.iterations += 1;
            delta = next_delta;
        }
    }

    Evaluation {
        relations: relations
            .into_iter()
            .map(|(predicate, relation)| (predicate, relation.tuples))
            .collect(),
        complete: true,
        reason: None,
        stats,
    }
}

pub fn query(evaluation: &Evaluation, query: &Query) -> Vec<BTreeMap<String, String>> {
    let Some(tuples) = evaluation.relations.get(&query.atom.predicate) else {
        return Vec::new();
    };
    let mut answers = BTreeSet::<BTreeMap<String, String>>::new();
    for tuple in tuples {
        if tuple.len() != query.atom.terms.len() {
            continue;
        }
        let mut answer = BTreeMap::new();
        let mut matches = true;
        for (term, value) in query.atom.terms.iter().zip(tuple) {
            match term {
                Term::Constant(constant) if constant != value => {
                    matches = false;
                    break;
                }
                Term::Constant(_) => {}
                Term::Variable(name) => {
                    if answer
                        .insert(name.clone(), value.clone())
                        .is_some_and(|previous| previous != *value)
                    {
                        matches = false;
                        break;
                    }
                }
            }
        }
        if matches {
            answers.insert(answer);
        }
    }
    answers.into_iter().collect()
}

fn empty_relations_for(
    predicates: &BTreeSet<String>,
    relations: &BTreeMap<String, Relation>,
) -> BTreeMap<String, Relation> {
    predicates
        .iter()
        .filter_map(|predicate| {
            relations
                .get(predicate)
                .map(|relation| (predicate.clone(), Relation::new(relation.arity)))
        })
        .collect()
}

fn commit_candidates(
    predicate: &str,
    candidates: BTreeSet<Vec<String>>,
    relations: &mut BTreeMap<String, Relation>,
    delta: &mut BTreeMap<String, Relation>,
    stats: &mut Stats,
    max_facts: usize,
) -> Result<(), String> {
    for tuple in candidates {
        let Some(relation) = relations.get_mut(predicate) else {
            return Err(format!("missing relation for predicate {predicate}"));
        };
        if !relation.tuples.contains(&tuple) && stats.facts >= max_facts {
            return Err(format!("fact budget exceeded (max_facts={max_facts})"));
        }
        if relation.insert(tuple.clone()) {
            stats.facts += 1;
            stats.derived_facts += 1;
            if let Some(changes) = delta.get_mut(predicate) {
                changes.insert(tuple);
            }
        }
    }
    Ok(())
}

fn derive_rule(
    rule: &Rule,
    delta_position: Option<(&usize, &BTreeMap<String, Relation>)>,
    relations: &BTreeMap<String, Relation>,
    stats: &mut Stats,
) -> BTreeSet<Vec<String>> {
    let mut output = BTreeSet::new();
    let mut bindings = HashMap::new();
    join_body(
        rule,
        0,
        delta_position,
        relations,
        &mut bindings,
        &mut output,
        stats,
    );
    output
}

fn join_body(
    rule: &Rule,
    body_position: usize,
    delta_position: Option<(&usize, &BTreeMap<String, Relation>)>,
    relations: &BTreeMap<String, Relation>,
    bindings: &mut HashMap<String, String>,
    output: &mut BTreeSet<Vec<String>>,
    stats: &mut Stats,
) {
    if body_position == rule.body.len() {
        let tuple = rule
            .head
            .terms
            .iter()
            .map(|term| match term {
                Term::Constant(value) => Some(value.clone()),
                Term::Variable(name) => bindings.get(name).cloned(),
            })
            .collect::<Option<Vec<_>>>();
        if let Some(tuple) = tuple {
            stats.rule_work = stats.rule_work.saturating_add(1);
            stats.tuple_candidates = stats.tuple_candidates.saturating_add(1);
            output.insert(tuple);
        }
        return;
    }

    let atom = &rule.body[body_position];
    let source = match delta_position {
        Some((selected_position, deltas)) if *selected_position == body_position => {
            deltas.get(&atom.predicate)
        }
        _ => relations.get(&atom.predicate),
    };
    let Some(relation) = source else {
        return;
    };
    let constraints = atom
        .terms
        .iter()
        .map(|term| match term {
            Term::Constant(value) => Some(value.clone()),
            Term::Variable(name) => bindings.get(name).cloned(),
        })
        .collect::<Vec<_>>();
    let rows = relation.matching(&constraints);
    for row in rows {
        let mut added = Vec::new();
        let mut matches = true;
        for (term, value) in atom.terms.iter().zip(row.iter()) {
            match term {
                Term::Constant(constant) if constant != value => {
                    matches = false;
                    break;
                }
                Term::Constant(_) => {}
                Term::Variable(name) => match bindings.get(name) {
                    Some(bound) if bound != value => {
                        matches = false;
                        break;
                    }
                    Some(_) => {}
                    None => {
                        bindings.insert(name.clone(), value.clone());
                        added.push(name.clone());
                    }
                },
            }
        }
        if matches {
            join_body(
                rule,
                body_position + 1,
                delta_position,
                relations,
                bindings,
                output,
                stats,
            );
        }
        for variable in added {
            bindings.remove(&variable);
        }
    }
}

fn dependency_components(
    arities: &BTreeMap<String, usize>,
    rules: &[Rule],
) -> (Vec<BTreeSet<String>>, BTreeMap<String, usize>) {
    let mut graph = arities
        .keys()
        .map(|predicate| (predicate.clone(), BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    let mut reverse = graph.clone();
    for rule in rules {
        for atom in &rule.body {
            if let Some(edges) = graph.get_mut(&atom.predicate) {
                edges.insert(rule.head.predicate.clone());
            }
            if let Some(edges) = reverse.get_mut(&rule.head.predicate) {
                edges.insert(atom.predicate.clone());
            }
        }
    }

    let mut seen = BTreeSet::new();
    let mut finish = Vec::new();
    for node in graph.keys() {
        if !seen.insert(node.clone()) {
            continue;
        }
        let mut stack = vec![(
            node.clone(),
            graph[node].iter().cloned().collect::<Vec<_>>(),
            0,
        )];
        while let Some((current, neighbors, next_neighbor)) = stack.last_mut() {
            if *next_neighbor == neighbors.len() {
                finish.push(current.clone());
                stack.pop();
                continue;
            }
            let neighbor = neighbors[*next_neighbor].clone();
            *next_neighbor += 1;
            if seen.insert(neighbor.clone()) {
                let outgoing = graph
                    .get(&neighbor)
                    .map(|edges| edges.iter().cloned().collect())
                    .unwrap_or_default();
                stack.push((neighbor, outgoing, 0));
            }
        }
    }

    seen.clear();
    let mut components = Vec::new();
    for node in finish.iter().rev() {
        if !seen.insert(node.clone()) {
            continue;
        }
        let mut component = BTreeSet::new();
        let mut stack = vec![node.clone()];
        while let Some(current) = stack.pop() {
            component.insert(current.clone());
            if let Some(neighbors) = reverse.get(&current) {
                for neighbor in neighbors {
                    if seen.insert(neighbor.clone()) {
                        stack.push(neighbor.clone());
                    }
                }
            }
        }
        components.push(component);
    }
    let component_of = components
        .iter()
        .enumerate()
        .flat_map(|(component_id, component)| {
            component
                .iter()
                .map(move |predicate| (predicate.clone(), component_id))
        })
        .collect();
    (components, component_of)
}

fn dependency_order(
    components: &[BTreeSet<String>],
    component_of: &BTreeMap<String, usize>,
    rules: &[Rule],
) -> Vec<usize> {
    let mut outgoing = vec![BTreeSet::new(); components.len()];
    let mut dependencies = vec![BTreeSet::new(); components.len()];
    for rule in rules {
        let Some(&head_component) = component_of.get(&rule.head.predicate) else {
            continue;
        };
        for atom in &rule.body {
            let Some(&body_component) = component_of.get(&atom.predicate) else {
                continue;
            };
            if body_component != head_component && outgoing[body_component].insert(head_component) {
                dependencies[head_component].insert(body_component);
            }
        }
    }

    let mut ready = BTreeSet::<(String, usize)>::new();
    let mut indegree = dependencies.iter().map(BTreeSet::len).collect::<Vec<_>>();
    for (component_id, degree) in indegree.iter().enumerate() {
        if *degree == 0 {
            let first_predicate = components[component_id]
                .iter()
                .next()
                .cloned()
                .unwrap_or_default();
            ready.insert((first_predicate, component_id));
        }
    }

    let mut order = Vec::with_capacity(components.len());
    while let Some((first_predicate, component_id)) = ready.iter().next().cloned() {
        ready.remove(&(first_predicate, component_id));
        order.push(component_id);
        for dependent in &outgoing[component_id] {
            indegree[*dependent] -= 1;
            if indegree[*dependent] == 0 {
                let first_predicate = components[*dependent]
                    .iter()
                    .next()
                    .cloned()
                    .unwrap_or_default();
                ready.insert((first_predicate, *dependent));
            }
        }
    }
    order
}

fn partial_evaluation(
    relations: BTreeMap<String, Relation>,
    mut stats: Stats,
    reason: String,
) -> Evaluation {
    stats.facts = relations
        .values()
        .map(|relation| relation.tuples.len())
        .sum();
    Evaluation {
        relations: relations
            .into_iter()
            .map(|(predicate, relation)| (predicate, relation.tuples))
            .collect(),
        complete: false,
        reason: Some(reason),
        stats,
    }
}
