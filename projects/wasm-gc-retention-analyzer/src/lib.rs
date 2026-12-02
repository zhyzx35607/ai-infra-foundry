use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;

pub const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_OBJECTS: usize = 100_000;
pub const MAX_EDGES: usize = 500_000;
pub const MAX_ID_BYTES: usize = 256;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Snapshot {
    pub roots: Vec<String>,
    pub objects: Vec<ObjectRecord>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ObjectRecord {
    pub id: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub size: u64,
    #[serde(default)]
    pub references: Vec<String>,
}

pub fn parse_snapshot<R: Read>(reader: R) -> Result<Snapshot, String> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_SNAPSHOT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read snapshot: {e}"))?;
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(format!("snapshot exceeds {MAX_SNAPSHOT_BYTES} bytes"));
    }
    let snapshot: Snapshot =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid snapshot JSON: {e}"))?;
    validate(&snapshot)?;
    Ok(snapshot)
}

fn validate(snapshot: &Snapshot) -> Result<(), String> {
    if snapshot.objects.len() > MAX_OBJECTS {
        return Err(format!("object count exceeds {MAX_OBJECTS}"));
    }
    if snapshot.roots.len() > MAX_OBJECTS {
        return Err(format!("root count exceeds {MAX_OBJECTS}"));
    }
    let edges: usize = snapshot.objects.iter().map(|o| o.references.len()).sum();
    if edges > MAX_EDGES {
        return Err(format!("edge count exceeds {MAX_EDGES}"));
    }
    let mut ids = BTreeSet::new();
    for o in &snapshot.objects {
        validate_id(&o.id, "object")?;
        validate_id(&o.type_name, "type")?;
        if !ids.insert(o.id.as_str()) {
            return Err(format!("duplicate object id {:?}", o.id));
        }
        for target in &o.references {
            validate_id(target, "reference")?;
        }
    }
    for root in &snapshot.roots {
        validate_id(root, "root")?;
    }
    Ok(())
}

fn validate_id(value: &str, kind: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_ID_BYTES {
        return Err(format!(
            "{kind} identifier must contain 1..={MAX_ID_BYTES} bytes"
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct InvalidEdge {
    pub from: String,
    pub to: String,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ObjectReport {
    pub id: String,
    pub type_name: String,
    pub shallow_size: u64,
    pub retained_size: u64,
    pub dominator: Option<String>,
    pub witness_path: Vec<String>,
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub object_count: usize,
    pub reachable_count: usize,
    pub unreachable: Vec<String>,
    pub invalid_edges: Vec<InvalidEdge>,
    pub objects: Vec<ObjectReport>,
}

pub fn analyze(snapshot: &Snapshot) -> Result<Report, String> {
    validate(snapshot)?;
    let objects: BTreeMap<&str, &ObjectRecord> = snapshot
        .objects
        .iter()
        .map(|o| (o.id.as_str(), o))
        .collect();
    let mut invalid_edges = Vec::new();
    let mut graph: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for o in &snapshot.objects {
        let mut targets = Vec::new();
        for target in &o.references {
            if objects.contains_key(target.as_str()) {
                targets.push(target.as_str());
            } else {
                invalid_edges.push(InvalidEdge {
                    from: o.id.clone(),
                    to: target.clone(),
                });
            }
        }
        targets.sort_unstable();
        targets.dedup();
        graph.insert(o.id.as_str(), targets);
    }
    invalid_edges.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));

    let mut reachable = BTreeSet::new();
    let mut parent = BTreeMap::<&str, &str>::new();
    let mut queue = VecDeque::new();
    let mut roots = snapshot
        .roots
        .iter()
        .filter(|r| objects.contains_key(r.as_str()))
        .map(String::as_str)
        .collect::<Vec<_>>();
    roots.sort_unstable();
    roots.dedup();
    for root in roots {
        if reachable.insert(root) {
            queue.push_back(root);
        }
    }
    while let Some(node) = queue.pop_front() {
        for &next in &graph[node] {
            if reachable.insert(next) {
                parent.insert(next, node);
                queue.push_back(next);
            }
        }
    }
    let mut unreachable = objects
        .keys()
        .filter(|id| !reachable.contains(**id))
        .map(|s| (*s).to_owned())
        .collect::<Vec<_>>();
    unreachable.sort();

    let mut reachable_nodes = reachable.iter().copied().collect::<Vec<_>>();
    reachable_nodes.sort_unstable();
    let root_virtual = "\0virtual-root";
    let mut all = vec![root_virtual];
    all.extend(reachable_nodes.iter().copied());
    let mut preds: BTreeMap<&str, Vec<&str>> = all.iter().map(|&n| (n, Vec::new())).collect();
    for root in snapshot
        .roots
        .iter()
        .map(String::as_str)
        .filter(|r| reachable.contains(r))
    {
        preds.get_mut(root).unwrap().push(root_virtual);
    }
    for &from in &reachable_nodes {
        for &to in &graph[from] {
            if reachable.contains(to) {
                preds.get_mut(to).unwrap().push(from);
            }
        }
    }
    for p in preds.values_mut() {
        p.sort_unstable();
        p.dedup();
    }

    let mut postorder = Vec::new();
    let mut seen = BTreeSet::new();
    let mut dfs = vec![(root_virtual, false)];
    while let Some((node, expanded)) = dfs.pop() {
        if expanded {
            postorder.push(node);
            continue;
        }
        if !seen.insert(node) {
            continue;
        }
        dfs.push((node, true));
        let successors = if node == root_virtual {
            snapshot
                .roots
                .iter()
                .map(String::as_str)
                .filter(|r| reachable.contains(r))
                .collect::<Vec<_>>()
        } else {
            graph[node]
                .iter()
                .copied()
                .filter(|n| reachable.contains(n))
                .collect::<Vec<_>>()
        };
        for next in successors.into_iter().rev() {
            if !seen.contains(next) {
                dfs.push((next, false));
            }
        }
    }
    postorder.reverse();
    let rpo: BTreeMap<&str, usize> = postorder.iter().enumerate().map(|(i, n)| (*n, i)).collect();

    let mut idom: BTreeMap<&str, &str> = BTreeMap::new();
    idom.insert(root_virtual, root_virtual);
    let mut changed = true;
    while changed {
        changed = false;
        for &node in &reachable_nodes {
            let incoming = &preds[node];
            let mut iter = incoming.iter().copied().filter(|p| idom.contains_key(p));
            let Some(mut candidate) = iter.next() else {
                continue;
            };
            for pred in iter {
                candidate = intersect(candidate, pred, &idom, &rpo);
            }
            if idom.get(node) != Some(&candidate) {
                idom.insert(node, candidate);
                changed = true;
            }
        }
    }
    let mut children: BTreeMap<&str, Vec<&str>> = all.iter().map(|&n| (n, Vec::new())).collect();
    for (&node, &dom) in &idom {
        if node != root_virtual {
            children.get_mut(dom).unwrap().push(node);
        }
    }
    for c in children.values_mut() {
        c.sort_unstable();
    }
    let mut retained: BTreeMap<&str, u64> = BTreeMap::new();
    let mut order = Vec::new();
    let mut stack = vec![root_virtual];
    while let Some(n) = stack.pop() {
        order.push(n);
        stack.extend(children[n].iter().copied());
    }
    for &n in order.iter().rev() {
        let mut total = if n == root_virtual {
            0
        } else {
            objects[n].size
        };
        for &child in &children[n] {
            total = total
                .checked_add(retained[child])
                .ok_or_else(|| "retained-size sum overflows u64".to_string())?;
        }
        retained.insert(n, total);
    }
    let mut reports = Vec::new();
    for &id in &reachable_nodes {
        let mut path = vec![id.to_owned()];
        let mut cursor = id;
        while let Some(&p) = parent.get(cursor) {
            path.push(p.to_owned());
            cursor = p;
        }
        path.reverse();
        let dom = idom[id];
        reports.push(ObjectReport {
            id: id.to_owned(),
            type_name: objects[id].type_name.clone(),
            shallow_size: objects[id].size,
            retained_size: retained[id],
            dominator: (dom != root_virtual).then(|| dom.to_owned()),
            witness_path: path,
        });
    }
    reports.sort_by(|a, b| {
        b.retained_size
            .cmp(&a.retained_size)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(Report {
        object_count: snapshot.objects.len(),
        reachable_count: reachable.len(),
        unreachable,
        invalid_edges,
        objects: reports,
    })
}

fn intersect<'a>(
    mut a: &'a str,
    mut b: &'a str,
    idom: &BTreeMap<&'a str, &'a str>,
    rpo: &BTreeMap<&'a str, usize>,
) -> &'a str {
    while a != b {
        while rpo[a] > rpo[b] {
            a = idom[a];
        }
        while rpo[b] > rpo[a] {
            b = idom[b];
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn computes_dominators_retained_sizes_and_diagnostics() {
        let input = br#"{"roots":["a"],"objects":[{"id":"a","type":"Root","size":10,"references":["b","c","missing"]},{"id":"b","type":"Node","size":20,"references":["d"]},{"id":"c","type":"Node","size":30,"references":["d"]},{"id":"d","type":"Leaf","size":5},{"id":"lost","type":"Node","size":7}]}"#;
        let snap = parse_snapshot(&input[..]).unwrap();
        let report = analyze(&snap).unwrap();
        assert_eq!(report.reachable_count, 4);
        assert_eq!(report.unreachable, ["lost"]);
        assert_eq!(
            report.invalid_edges,
            [InvalidEdge {
                from: "a".into(),
                to: "missing".into()
            }]
        );
        let get = |id: &str| report.objects.iter().find(|o| o.id == id).unwrap();
        assert_eq!(get("a").retained_size, 65);
        assert_eq!(get("b").retained_size, 20);
        assert_eq!(get("c").retained_size, 30);
        assert_eq!(get("d").dominator, Some("a".into()));
        assert_eq!(get("d").witness_path, ["a", "b", "d"]);
    }
    #[test]
    fn malformed_and_over_limit_inputs_fail() {
        assert!(parse_snapshot(&b"{"[..])
            .unwrap_err()
            .contains("invalid snapshot JSON"));
        let too_many = Snapshot {
            roots: vec![],
            objects: (0..=MAX_OBJECTS)
                .map(|i| ObjectRecord {
                    id: i.to_string(),
                    type_name: "T".into(),
                    size: 0,
                    references: vec![],
                })
                .collect(),
        };
        assert!(validate(&too_many)
            .unwrap_err()
            .contains("object count exceeds"));
    }
}
