use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, Read},
};

#[derive(Clone, Debug, Deserialize)]
struct Query {
    relations: Vec<Relation>,
    joins: Vec<Join>,
    #[serde(default)]
    projection: Vec<String>,
    #[serde(default)]
    hardware: Hardware,
    #[serde(default)]
    search: Search,
}
#[derive(Clone, Debug, Deserialize)]
struct Relation {
    name: String,
    rows: f64,
    #[serde(default)]
    columns: BTreeMap<String, Column>,
    #[serde(default)]
    filters: Vec<Filter>,
}
#[derive(Clone, Debug, Deserialize)]
struct Column {
    ndv: f64,
}
#[derive(Clone, Debug, Deserialize)]
struct Filter {
    column: String,
    selectivity: f64,
}
#[derive(Clone, Debug, Deserialize)]
struct Join {
    left: String,
    left_key: String,
    right: String,
    right_key: String,
    selectivity: f64,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
struct Hardware {
    memory_bytes: f64,
    row_width_bytes: f64,
    hash_cpu_per_row: f64,
    nested_loop_cpu_per_pair: f64,
    spill_penalty: f64,
}
impl Default for Hardware {
    fn default() -> Self {
        Self {
            memory_bytes: 64.0 * 1024.0 * 1024.0,
            row_width_bytes: 100.0,
            hash_cpu_per_row: 1.0,
            nested_loop_cpu_per_pair: 4.0,
            spill_penalty: 3.0,
        }
    }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
struct Search {
    dp_relation_limit: usize,
    beam_width: usize,
    max_expansions: usize,
    top_plans: usize,
}
impl Default for Search {
    fn default() -> Self {
        Self {
            dp_relation_limit: 10,
            beam_width: 32,
            max_expansions: 10000,
            top_plans: 5,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Plan {
    Scan {
        relation: String,
        rows: f64,
        filtered_rows: f64,
    },
    Join {
        algorithm: String,
        left: Box<Plan>,
        right: Box<Plan>,
        rows: f64,
        cost: f64,
        memory_bytes: f64,
        spill: bool,
        predicates: Vec<String>,
    },
}
#[derive(Clone, Debug)]
struct Candidate {
    plan: Plan,
    mask: u64,
    rows: f64,
    cost: f64,
    description: String,
}
#[derive(Serialize)]
struct Output {
    selected: Plan,
    total_cost: f64,
    estimated_rows: f64,
    alternatives: Vec<Alternative>,
    diagnostics: Diagnostics,
    projection: Vec<String>,
}
#[derive(Serialize)]
struct Alternative {
    cost: f64,
    estimated_rows: f64,
    plan: String,
    explanation: String,
}
#[derive(Serialize)]
struct Diagnostics {
    strategy: String,
    relations: usize,
    expansions: usize,
    search_truncated: bool,
    disconnected_components: Vec<Vec<String>>,
    warnings: Vec<String>,
}

fn valid_prob(x: f64) -> bool {
    x.is_finite() && (0.0..=1.0).contains(&x)
}
fn validate(q: &Query) -> Result<(), String> {
    let n = q.relations.len();
    if n == 0 || n > 63 {
        return Err("relations must contain 1..=63 entries".into());
    }
    let mut names = BTreeSet::new();
    for r in &q.relations {
        if r.name.is_empty() || !names.insert(r.name.clone()) {
            return Err(format!("relation name is empty or duplicated: {}", r.name));
        }
        if !r.rows.is_finite() || r.rows < 0.0 {
            return Err(format!("invalid row count for {}", r.name));
        }
        for (c, s) in &r.columns {
            if c.is_empty() || !s.ndv.is_finite() || s.ndv <= 0.0 {
                return Err(format!("invalid column statistics {}.{}", r.name, c));
            }
        }
        for f in &r.filters {
            if !r.columns.contains_key(&f.column) || !valid_prob(f.selectivity) {
                return Err(format!("invalid filter on {}.{}", r.name, f.column));
            }
        }
    }
    for j in &q.joins {
        if j.left == j.right || !names.contains(&j.left) || !names.contains(&j.right) {
            return Err(format!("invalid join endpoints {} and {}", j.left, j.right));
        }
        if !q
            .relations
            .iter()
            .find(|r| r.name == j.left)
            .unwrap()
            .columns
            .contains_key(&j.left_key)
            || !q
                .relations
                .iter()
                .find(|r| r.name == j.right)
                .unwrap()
                .columns
                .contains_key(&j.right_key)
            || !valid_prob(j.selectivity)
        {
            return Err(format!(
                "invalid join predicate {}.{} = {}.{}",
                j.left, j.left_key, j.right, j.right_key
            ));
        }
    }
    for field in &q.projection {
        let Some((relation, column)) = field.split_once('.') else {
            return Err(format!("projection must use relation.column: {field}"));
        };
        if !q
            .relations
            .iter()
            .any(|r| r.name == relation && r.columns.contains_key(column))
        {
            return Err(format!("unknown projected column: {field}"));
        }
    }
    if !q.hardware.memory_bytes.is_finite()
        || q.hardware.memory_bytes <= 0.0
        || !q.hardware.row_width_bytes.is_finite()
        || q.hardware.row_width_bytes <= 0.0
        || !q.hardware.hash_cpu_per_row.is_finite()
        || q.hardware.hash_cpu_per_row <= 0.0
        || !q.hardware.nested_loop_cpu_per_pair.is_finite()
        || q.hardware.nested_loop_cpu_per_pair <= 0.0
        || !q.hardware.spill_penalty.is_finite()
        || q.hardware.spill_penalty < 1.0
    {
        return Err("hardware costs and memory must be positive (spill_penalty >= 1)".into());
    }
    if q.search.dp_relation_limit == 0
        || q.search.beam_width == 0
        || q.search.max_expansions == 0
        || q.search.top_plans == 0
    {
        return Err("search limits must be positive".into());
    }
    Ok(())
}
fn subset_join(q: &Query, a: u64, b: u64) -> Vec<&Join> {
    q.joins
        .iter()
        .filter(|j| {
            let li = q.relations.iter().position(|r| r.name == j.left).unwrap();
            let ri = q.relations.iter().position(|r| r.name == j.right).unwrap();
            ((a >> li) & 1 == 1 && (b >> ri) & 1 == 1) || ((a >> ri) & 1 == 1 && (b >> li) & 1 == 1)
        })
        .collect()
}
fn join(a: &Candidate, b: &Candidate, preds: &[&Join], q: &Query) -> Candidate {
    let selectivity: f64 = if preds.is_empty() {
        1.0
    } else {
        preds.iter().map(|p| p.selectivity).product()
    };
    let rows = (a.rows * b.rows * selectivity).max(0.0);
    let bytes = b.rows * q.hardware.row_width_bytes;
    let spill = bytes > q.hardware.memory_bytes;
    let hash = (a.rows + b.rows)
        * q.hardware.hash_cpu_per_row
        * if spill { q.hardware.spill_penalty } else { 1.0 };
    let nested = a.rows * b.rows * q.hardware.nested_loop_cpu_per_pair;
    let (algorithm, opcost, memory) = if hash <= nested {
        ("hash_join", hash, bytes.min(q.hardware.memory_bytes))
    } else {
        (
            "nested_loop",
            nested,
            (b.rows * q.hardware.row_width_bytes).min(q.hardware.memory_bytes),
        )
    };
    let total = a.cost + b.cost + opcost;
    let names = preds
        .iter()
        .map(|p| format!("{}.{}={}.{}", p.left, p.left_key, p.right, p.right_key))
        .collect();
    let plan = Plan::Join {
        algorithm: algorithm.into(),
        left: Box::new(a.plan.clone()),
        right: Box::new(b.plan.clone()),
        rows,
        cost: opcost,
        memory_bytes: memory,
        spill,
        predicates: names,
    };
    let description = format!("{}: {} rows, cost {:.3}", plan_label(&plan), rows, total);
    Candidate {
        plan,
        mask: a.mask | b.mask,
        rows,
        cost: total,
        description,
    }
}
fn scan(q: &Query, i: usize) -> Candidate {
    let r = &q.relations[i];
    let rows = r.rows * r.filters.iter().map(|f| f.selectivity).product::<f64>();
    Candidate {
        plan: Plan::Scan {
            relation: r.name.clone(),
            rows: r.rows,
            filtered_rows: rows,
        },
        mask: 1 << i,
        rows,
        cost: rows * q.hardware.hash_cpu_per_row,
        description: format!("scan {}", r.name),
    }
}
fn plan_label(plan: &Plan) -> String {
    match plan {
        Plan::Scan { relation, .. } => relation.clone(),
        Plan::Join { left, right, .. } => format!("({} ⋈ {})", plan_label(left), plan_label(right)),
    }
}
fn enumerate(q: &Query) -> (Vec<Candidate>, usize, bool, String) {
    let n = q.relations.len();
    let full = (1u64 << n) - 1;
    let mut expansions = 0;
    if n <= q.search.dp_relation_limit && n <= 20 {
        let mut dp: BTreeMap<u64, Vec<Candidate>> = BTreeMap::new();
        for i in 0..n {
            dp.insert(1 << i, vec![scan(q, i)]);
        }
        for size in 2..=n {
            for mask in 1..=full {
                if mask.count_ones() as usize != size {
                    continue;
                }
                let mut best = Vec::new();
                let mut sub = (mask - 1) & mask;
                while sub > 0 {
                    let other = mask ^ sub;
                    if other > 0 && (sub & 1) != 0 {
                        if let (Some(ls), Some(rs)) = (dp.get(&sub), dp.get(&other)) {
                            for a in ls {
                                for b in rs {
                                    expansions += 1;
                                    let ps = subset_join(q, sub, other);
                                    best.push(join(a, b, &ps, q));
                                }
                            }
                        }
                    }
                    sub = (sub - 1) & mask;
                }
                best.sort_by(|a, b| a.cost.total_cmp(&b.cost));
                best.dedup_by(|a, b| a.description == b.description);
                best.truncate(q.search.top_plans);
                if !best.is_empty() {
                    dp.insert(mask, best);
                }
            }
        }
        let plans = dp.remove(&full).unwrap_or_default();
        (plans, expansions, false, "dynamic_programming".into())
    } else {
        let mut beam: Vec<Candidate> = (0..n).map(|i| scan(q, i)).collect();
        beam.sort_by(|a, b| a.cost.total_cmp(&b.cost));
        beam.truncate(q.search.beam_width);
        let mut best = Vec::new();
        while !beam.is_empty() && beam[0].mask != full && expansions < q.search.max_expansions {
            let mut next = Vec::new();
            for state in &beam {
                for i in 0..n {
                    if state.mask & (1 << i) == 0 {
                        let s = scan(q, i);
                        let p = subset_join(q, state.mask, s.mask);
                        expansions += 1;
                        next.push(join(state, &s, &p, q));
                        if expansions >= q.search.max_expansions {
                            break;
                        }
                    }
                }
                if expansions >= q.search.max_expansions {
                    break;
                }
            }
            next.sort_by(|a, b| a.cost.total_cmp(&b.cost));
            next.truncate(q.search.beam_width);
            beam = next;
            if beam.iter().any(|c| c.mask == full) {
                best = beam.iter().filter(|c| c.mask == full).cloned().collect();
                break;
            }
        }
        let truncated = expansions >= q.search.max_expansions;
        if best.is_empty() {
            if let Some(mut state) = beam.into_iter().next() {
                while state.mask != full {
                    let i = (0..n).find(|i| state.mask & (1 << i) == 0).unwrap();
                    let right = scan(q, i);
                    let predicates = subset_join(q, state.mask, right.mask);
                    state = join(&state, &right, &predicates, q);
                }
                best.push(state);
            }
        }
        (best, expansions, truncated, "bounded_beam".into())
    }
}
fn components(q: &Query) -> Vec<Vec<String>> {
    let mut left: BTreeSet<String> = q.relations.iter().map(|r| r.name.clone()).collect();
    let mut out = Vec::new();
    while let Some(seed) = left.iter().next().cloned() {
        left.remove(&seed);
        let mut comp = vec![seed];
        let mut changed = true;
        while changed {
            changed = false;
            for j in &q.joins {
                let l = comp.contains(&j.left);
                let r = comp.contains(&j.right);
                if l && !r && left.remove(&j.right) {
                    comp.push(j.right.clone());
                    changed = true;
                }
                if r && !l && left.remove(&j.left) {
                    comp.push(j.left.clone());
                    changed = true;
                }
            }
        }
        comp.sort();
        out.push(comp);
    }
    out
}
fn run(q: Query) -> Result<Output, String> {
    validate(&q)?;
    let (mut plans, expansions, truncated, strategy) = enumerate(&q);
    if plans.is_empty() {
        return Err("search bound prevented a complete plan".into());
    }
    plans.sort_by(|a, b| a.cost.total_cmp(&b.cost));
    let selected = plans[0].clone();
    let alternatives = plans
        .iter()
        .skip(1)
        .map(|p| Alternative {
            cost: p.cost,
            estimated_rows: p.rows,
            plan: p.description.clone(),
            explanation: format!(
                "Rejected because its estimated total cost {:.3} exceeds selected cost {:.3}.",
                p.cost, selected.cost
            ),
        })
        .collect();
    let comps = components(&q);
    let mut warnings = Vec::new();
    if comps.len() > 1 {
        warnings.push(format!(
            "query graph has {} disconnected components; cross joins connect them",
            comps.len()
        ));
    }
    if truncated {
        warnings.push(
            "search reached max_expansions; selected result is best complete plan found".into(),
        );
    }
    Ok(Output {
        total_cost: selected.cost,
        estimated_rows: selected.rows,
        selected: selected.plan,
        alternatives,
        diagnostics: Diagnostics {
            strategy,
            relations: q.relations.len(),
            expansions,
            search_truncated: truncated,
            disconnected_components: comps,
            warnings,
        },
        projection: q.projection,
    })
}
fn main() {
    let args: Vec<String> = env::args().collect();
    let input = if args.len() > 1 {
        match fs::read_to_string(&args[1]) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("cannot read {}: {}", args[1], e);
                std::process::exit(2)
            }
        }
    } else {
        let mut s = String::new();
        if let Err(e) = io::stdin().read_to_string(&mut s) {
            eprintln!("stdin: {}", e);
            std::process::exit(2);
        }
        s
    };
    let result = serde_json::from_str::<Query>(&input)
        .map_err(|e| e.to_string())
        .and_then(run);
    match result {
        Ok(o) => println!("{}", serde_json::to_string_pretty(&o).unwrap()),
        Err(e) => {
            eprintln!("optimizer: {}", e);
            std::process::exit(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn q(n: usize) -> Query {
        let relations = (0..n)
            .map(|i| Relation {
                name: format!("r{i}"),
                rows: (i as f64 + 1.0) * 100.0,
                columns: BTreeMap::from([("id".into(), Column { ndv: 100.0 })]),
                filters: vec![],
            })
            .collect();
        let joins = (0..n.saturating_sub(1))
            .map(|i| Join {
                left: format!("r{i}"),
                left_key: "id".into(),
                right: format!("r{}", i + 1),
                right_key: "id".into(),
                selectivity: 0.01,
            })
            .collect();
        Query {
            relations,
            joins,
            projection: vec![],
            hardware: Hardware::default(),
            search: Search {
                dp_relation_limit: 4,
                beam_width: 3,
                max_expansions: 10,
                top_plans: 3,
            },
        }
    }
    #[test]
    fn dp_and_beam_are_reproducible_and_report_graph() {
        let a = run(q(3)).unwrap();
        let b = run(q(3)).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        assert_eq!(a.diagnostics.strategy, "dynamic_programming");
        assert_eq!(a.estimated_rows, 600.0);
    }
    #[test]
    fn disconnected_and_bound_are_reported() {
        let mut x = q(5);
        x.joins.truncate(2);
        let o = run(x).unwrap();
        assert_eq!(o.diagnostics.strategy, "bounded_beam");
        assert_eq!(o.diagnostics.disconnected_components.len(), 3);
        assert!(o.diagnostics.search_truncated);
    }
    #[test]
    fn invalid_stats_are_rejected() {
        let mut x = q(2);
        x.relations[0].filters.push(Filter {
            column: "missing".into(),
            selectivity: 0.5,
        });
        assert!(run(x).is_err());
    }
}
