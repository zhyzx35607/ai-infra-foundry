use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
};

const MAX_LINE: usize = 1 << 20;
const MAX_SPANS: usize = 100_000;
const MAX_LINKS: usize = 500_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Span {
    trace_id: String,
    span_id: String,
    #[serde(default)]
    parent_span_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    links: Vec<Link>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Link {
    trace_id: String,
    span_id: String,
    #[serde(default)]
    attributes: BTreeMap<String, serde_json::Value>,
}
#[derive(Clone, Debug, Serialize)]
struct Edge {
    from: String,
    to: String,
    kind: &'static str,
}
#[derive(Clone, Debug, Serialize)]
struct Finding {
    kind: String,
    path: String,
    evidence: String,
}
#[derive(Serialize)]
struct Report {
    spans: Vec<Span>,
    edges: Vec<Edge>,
    findings: Vec<Finding>,
    summary: Summary,
}
#[derive(Serialize)]
struct Summary {
    traces: usize,
    spans: usize,
    parent_edges: usize,
    link_edges: usize,
    findings: usize,
    connected_components: usize,
}

fn valid_id(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit()) && s.bytes().any(|b| b != b'0')
}
fn key(t: &str, s: &str) -> String {
    format!("{t}/{s}")
}
fn visit(
    node: &str,
    graph: &BTreeMap<String, Vec<String>>,
    state: &mut BTreeMap<String, u8>,
    stack: &mut Vec<String>,
    cycles: &mut BTreeSet<String>,
) {
    match state.get(node).copied().unwrap_or(0) {
        2 => return,
        1 => {
            if let Some(i) = stack.iter().position(|x| x == node) {
                cycles.insert(stack[i..].join(" -> "));
            }
            return;
        }
        _ => {}
    }
    state.insert(node.to_owned(), 1);
    stack.push(node.to_owned());
    if let Some(next) = graph.get(node) {
        for n in next {
            visit(n, graph, state, stack, cycles);
        }
    }
    stack.pop();
    state.insert(node.to_owned(), 2);
}
fn cycles(graph: &BTreeMap<String, Vec<String>>) -> BTreeSet<String> {
    let mut state = BTreeMap::new();
    let mut out = BTreeSet::new();
    for n in graph.keys() {
        visit(n, graph, &mut state, &mut Vec::new(), &mut out);
    }
    out
}

fn build(mut spans: Vec<Span>) -> Result<Report, String> {
    spans.sort_by(|a, b| (&a.trace_id, &a.span_id).cmp(&(&b.trace_id, &b.span_id)));
    let mut by_id = BTreeMap::new();
    for (i, s) in spans.iter().enumerate() {
        if !valid_id(&s.trace_id, 32) || !valid_id(&s.span_id, 16) {
            return Err(format!("span[{i}] has malformed trace_id or span_id"));
        }
        if !s.parent_span_id.is_empty() && !valid_id(&s.parent_span_id, 16) {
            return Err(format!("span[{i}].parent_span_id is malformed"));
        }
        let k = key(&s.trace_id, &s.span_id);
        if by_id.insert(k.clone(), i).is_some() {
            return Err(format!("duplicate span identity at spans/{k}"));
        }
        if s.links.len() > MAX_LINKS {
            return Err(format!("span {k} exceeds link limit"));
        }
        for (j, l) in s.links.iter().enumerate() {
            if !valid_id(&l.trace_id, 32) || !valid_id(&l.span_id, 16) {
                return Err(format!("spans/{k}/links/{j} has malformed identity"));
            }
        }
    }
    let mut edges = Vec::new();
    let mut findings = Vec::new();
    let mut pg: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut lg: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut undirected: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut trace_set = BTreeSet::new();
    for s in &spans {
        trace_set.insert(s.trace_id.clone());
        let child = key(&s.trace_id, &s.span_id);
        undirected.entry(child.clone()).or_default();
        if !s.parent_span_id.is_empty() {
            let parent = key(&s.trace_id, &s.parent_span_id);
            if by_id.contains_key(&parent) {
                edges.push(Edge {
                    from: parent.clone(),
                    to: child.clone(),
                    kind: "parent",
                });
                pg.entry(parent.clone()).or_default().push(child.clone());
                undirected
                    .entry(parent.clone())
                    .or_default()
                    .insert(child.clone());
                undirected.entry(child.clone()).or_default().insert(parent);
            } else {
                findings.push(Finding {
                    kind: "missing_parent".into(),
                    path: format!("spans/{child}/parent_span_id"),
                    evidence: parent,
                });
            }
        }
        for (j, l) in s.links.iter().enumerate() {
            let target = key(&l.trace_id, &l.span_id);
            if l.trace_id != s.trace_id {
                findings.push(Finding {
                    kind: "cross_trace_link".into(),
                    path: format!("spans/{child}/links/{j}"),
                    evidence: target.clone(),
                });
            }
            if by_id.contains_key(&target) {
                edges.push(Edge {
                    from: child.clone(),
                    to: target.clone(),
                    kind: "link",
                });
                lg.entry(child.clone()).or_default().push(target.clone());
                undirected
                    .entry(target.clone())
                    .or_default()
                    .insert(child.clone());
                undirected.entry(child.clone()).or_default().insert(target);
            } else {
                findings.push(Finding {
                    kind: "dangling_link".into(),
                    path: format!("spans/{child}/links/{j}"),
                    evidence: target,
                });
            }
        }
    }
    for c in cycles(&pg) {
        findings.push(Finding {
            kind: "parent_cycle".into(),
            path: "parent_edges".into(),
            evidence: c,
        });
    }
    for c in cycles(&lg) {
        findings.push(Finding {
            kind: "link_cycle".into(),
            path: "link_edges".into(),
            evidence: c,
        });
    }
    edges.sort_by(|a, b| (&a.kind, &a.from, &a.to).cmp(&(&b.kind, &b.from, &b.to)));
    findings.sort_by(|a, b| (&a.kind, &a.path, &a.evidence).cmp(&(&b.kind, &b.path, &b.evidence)));
    let mut seen = BTreeSet::new();
    let mut components = 0;
    for n in undirected.keys() {
        if seen.insert(n.clone()) {
            components += 1;
            let mut todo = vec![n.clone()];
            while let Some(x) = todo.pop() {
                if let Some(ns) = undirected.get(&x) {
                    for y in ns {
                        if seen.insert(y.clone()) {
                            todo.push(y.clone());
                        }
                    }
                }
            }
        }
    }
    let parent_edges = edges.iter().filter(|e| e.kind == "parent").count();
    let link_edges = edges.len() - parent_edges;
    Ok(Report {
        summary: Summary {
            traces: trace_set.len(),
            spans: spans.len(),
            parent_edges,
            link_edges,
            findings: findings.len(),
            connected_components: components,
        },
        spans,
        edges,
        findings,
    })
}

fn read_input(path: &str) -> Result<Vec<Span>, String> {
    let input: Box<dyn Read> = if path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(path).map_err(|e| e.to_string())?)
    };
    let mut spans = Vec::new();
    let mut reader = BufReader::new(input);
    let mut line = Vec::new();
    let mut line_no = 0;
    loop {
        line.clear();
        let n = reader
            .read_until(b'\n', &mut line)
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        line_no += 1;
        if line.len() > MAX_LINE {
            return Err(format!("line {line_no} exceeds {MAX_LINE} bytes"));
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let s: Span = serde_json::from_slice(&line).map_err(|e| format!("line {line_no}: {e}"))?;
        spans.push(s);
        if spans.len() > MAX_SPANS {
            return Err(format!("input exceeds {MAX_SPANS} spans"));
        }
    }
    Ok(spans)
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut input = "-".to_owned();
    let mut output = None;
    let mut json = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--input" => input = args.next().ok_or("--input requires a path")?,
            "--output" => output = Some(args.next().ok_or("--output requires a path")?),
            "--json" => json = true,
            "-h" | "--help" => {
                println!("otel-span-link-inspector [--input FILE|-] [--output FILE] [--json]\nReads bounded OTLP-style span JSONL and emits stable graph JSON.");
                return Ok(());
            }
            _ => return Err(format!("unknown argument {a}")),
        }
    }
    let report = build(read_input(&input)?)?;
    let bytes = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    if json {
        let mut out = io::stdout().lock();
        out.write_all(&bytes).map_err(|e| e.to_string())?;
        out.write_all(b"\n").map_err(|e| e.to_string())?;
    } else {
        println!(
            "traces={} spans={} parent_edges={} link_edges={} components={} findings={}",
            report.summary.traces,
            report.summary.spans,
            report.summary.parent_edges,
            report.summary.link_edges,
            report.summary.connected_components,
            report.summary.findings
        );
    }
    if let Some(path) = output {
        let p = Path::new(&path);
        std::fs::write(p, [bytes.as_slice(), b"\n"].concat()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span(t: &str, s: &str, p: &str, links: Vec<Link>) -> Span {
        Span {
            trace_id: t.into(),
            span_id: s.into(),
            parent_span_id: p.into(),
            name: String::new(),
            links,
        }
    }
    const A: &str = "11111111111111111111111111111111";
    const B: &str = "22222222222222222222222222222222";
    #[test]
    fn parent_and_cross_trace_link_are_separate_and_dangling_reported() {
        let mut root = span(A, "0000000000000001", "", vec![]);
        root.links.push(Link {
            trace_id: B.into(),
            span_id: "0000000000000009".into(),
            attributes: BTreeMap::new(),
        });
        let child = span(A, "0000000000000002", "0000000000000001", vec![]);
        let r = build(vec![child, root]).unwrap();
        assert_eq!((r.summary.parent_edges, r.summary.link_edges), (1, 0));
        assert!(r.findings.iter().any(|f| f.kind == "cross_trace_link"));
        assert!(r.findings.iter().any(|f| f.kind == "dangling_link"));
    }
    #[test]
    fn detects_parent_and_link_cycles_independently() {
        let l = |id: &str| Link {
            trace_id: A.into(),
            span_id: id.into(),
            attributes: BTreeMap::new(),
        };
        let x = span(
            A,
            "0000000000000001",
            "0000000000000002",
            vec![l("0000000000000002")],
        );
        let y = span(
            A,
            "0000000000000002",
            "0000000000000001",
            vec![l("0000000000000001")],
        );
        let r = build(vec![x, y]).unwrap();
        assert!(r.findings.iter().any(|f| f.kind == "parent_cycle"));
        assert!(r.findings.iter().any(|f| f.kind == "link_cycle"));
    }
    #[test]
    fn rejects_malformed_and_duplicate_ids() {
        assert!(build(vec![span(A, "bad", "", vec![])]).is_err());
        let x = span(A, "0000000000000001", "", vec![]);
        assert!(build(vec![x.clone(), x]).is_err());
    }
}
