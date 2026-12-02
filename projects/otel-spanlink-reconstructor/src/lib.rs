use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TraceDocument {
    #[serde(rename = "resourceSpans")]
    #[serde(default)]
    pub resource_spans: Vec<ResourceSpans>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ResourceSpans {
    #[serde(rename = "scopeSpans")]
    #[serde(default)]
    pub scope_spans: Vec<ScopeSpans>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ScopeSpans {
    #[serde(default)]
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Span {
    #[serde(rename = "traceId")]
    pub trace_id: String,
    #[serde(rename = "spanId")]
    pub span_id: String,
    #[serde(rename = "parentSpanId", default)]
    pub parent_span_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "startTimeUnixNano", deserialize_with = "number_string")]
    pub start_ns: u64,
    #[serde(rename = "endTimeUnixNano", deserialize_with = "number_string")]
    pub end_ns: u64,
    #[serde(default)]
    pub links: Vec<SpanLink>,
    #[serde(default)]
    pub status: Option<serde_json::Value>,
}

fn number_string<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumberOrString {
        Number(u64),
        String(String),
    }
    match NumberOrString::deserialize(deserializer)? {
        NumberOrString::Number(value) => Ok(value),
        NumberOrString::String(value) => value.parse().map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpanLink {
    #[serde(rename = "traceId")]
    pub trace_id: String,
    #[serde(rename = "spanId")]
    pub span_id: String,
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub max_input_bytes: usize,
    pub max_spans: usize,
    pub max_edges: usize,
    pub clock_skew_tolerance_ns: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_input_bytes: 16 * 1024 * 1024,
            max_spans: 100_000,
            max_edges: 500_000,
            clock_skew_tolerance_ns: 2_000_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub span_id: String,
    pub related_span_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EdgeExplanation {
    pub from_span_id: String,
    pub to_span_id: String,
    pub kind: String,
    pub wait_ns: u64,
    pub critical: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpanAttribution {
    pub span_id: String,
    pub name: String,
    pub self_time_ns: u64,
    pub blocked_time_ns: u64,
    pub criticality_ns: u64,
    pub on_critical_path: bool,
    pub edges: Vec<EdgeExplanation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reconstruction {
    pub trace_id: String,
    pub critical_path_ns: u64,
    pub critical_path: Vec<String>,
    pub spans: Vec<SpanAttribution>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug)]
pub struct ReconError(pub String);
impl fmt::Display for ReconError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ReconError {}

#[derive(Debug, Clone)]
struct Edge {
    from: usize,
    to: usize,
    kind: &'static str,
    wait_ns: u64,
}

pub fn ingest<R: Read>(reader: R, config: Config) -> Result<Reconstruction, ReconError> {
    let mut bytes = Vec::new();
    reader
        .take(config.max_input_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ReconError(e.to_string()))?;
    if bytes.len() > config.max_input_bytes {
        return Err(ReconError("input exceeds configured byte limit".into()));
    }
    let document: TraceDocument = serde_json::from_slice(&bytes)
        .map_err(|e| ReconError(format!("invalid OTLP JSON: {e}")))?;
    reconstruct(document, config)
}

pub fn reconstruct(document: TraceDocument, config: Config) -> Result<Reconstruction, ReconError> {
    let mut spans = Vec::new();
    for resource in document.resource_spans {
        for scope in resource.scope_spans {
            spans.extend(scope.spans);
        }
    }
    if spans.len() > config.max_spans {
        return Err(ReconError("span count exceeds configured limit".into()));
    }
    spans.sort_by(|a, b| {
        a.trace_id
            .cmp(&b.trace_id)
            .then(a.start_ns.cmp(&b.start_ns))
            .then(a.span_id.cmp(&b.span_id))
    });
    let trace_id = spans
        .first()
        .map(|s| s.trace_id.clone())
        .unwrap_or_default();
    if spans.iter().any(|span| span.trace_id != trace_id) {
        return Err(ReconError(
            "input contains multiple traces, provide one trace per reconstruction".into(),
        ));
    }
    let mut diagnostics = Vec::new();
    let mut ids = BTreeMap::new();
    for (i, span) in spans.iter().enumerate() {
        if span.trace_id.len() != 32
            || !span.trace_id.bytes().all(|b| b.is_ascii_hexdigit())
            || span.span_id.len() != 16
            || !span.span_id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            diagnostics.push(diag(
                "invalid_span_id",
                &span.span_id,
                None,
                "32-hex-digit trace and 16-hex-digit span identifiers are required",
            ));
            continue;
        }
        if span.start_ns > span.end_ns {
            diagnostics.push(diag(
                "invalid_interval",
                &span.span_id,
                None,
                "span end precedes start",
            ));
            continue;
        }
        if ids
            .entry((span.trace_id.clone(), span.span_id.clone()))
            .or_insert(i)
            != &i
        {
            diagnostics.push(diag(
                "duplicate_span",
                &span.span_id,
                None,
                "duplicate span identifier was ignored",
            ));
        }
    }
    // Keep the first span for duplicate IDs and exclude malformed intervals and duplicates.
    let mut seen = BTreeSet::new();
    let valid: Vec<bool> = spans
        .iter()
        .map(|s| {
            s.start_ns <= s.end_ns
                && s.trace_id.len() == 32
                && s.trace_id.bytes().all(|b| b.is_ascii_hexdigit())
                && s.span_id.len() == 16
                && s.span_id.bytes().all(|b| b.is_ascii_hexdigit())
                && seen.insert((s.trace_id.clone(), s.span_id.clone()))
        })
        .collect();
    let mut edges = Vec::new();
    let mut edge_diagnostics = Vec::new();
    let exceeded_edge_limit = {
        let mut collector = EdgeCollector {
            spans: &spans,
            valid: &valid,
            ids: &ids,
            skew: config.clock_skew_tolerance_ns,
            max_edges: config.max_edges,
            exceeded_edge_limit: false,
            edges: &mut edges,
            diagnostics: &mut edge_diagnostics,
        };
        for (to, span) in spans.iter().enumerate() {
            if !valid[to] {
                continue;
            }
            if !span.parent_span_id.is_empty() {
                collector.add(to, &span.trace_id, &span.parent_span_id, "parent");
            }
            for link in &span.links {
                collector.add(to, &link.trace_id, &link.span_id, "link");
            }
        }
        collector.exceeded_edge_limit
    };
    diagnostics.extend(edge_diagnostics);
    if exceeded_edge_limit {
        return Err(ReconError("edge count exceeds configured limit".into()));
    }
    edges.sort_by(|a, b| {
        spans[a.from]
            .span_id
            .cmp(&spans[b.from].span_id)
            .then(spans[a.to].span_id.cmp(&spans[b.to].span_id))
            .then(a.kind.cmp(b.kind))
    });
    let n = spans.len();
    let mut outgoing = vec![Vec::new(); n];
    let mut indegree = vec![0usize; n];
    for (ei, edge) in edges.iter().enumerate() {
        outgoing[edge.from].push(ei);
        indegree[edge.to] += 1;
    }
    let mut ready: BTreeSet<(String, usize)> = indegree
        .iter()
        .enumerate()
        .filter(|(i, d)| **d == 0 && valid[*i])
        .map(|(i, _)| (spans[i].span_id.clone(), i))
        .collect();
    let mut order = Vec::new();
    while let Some((id, node)) = ready.iter().next().cloned() {
        ready.remove(&(id, node));
        order.push(node);
        for &ei in &outgoing[node] {
            let to = edges[ei].to;
            indegree[to] -= 1;
            if indegree[to] == 0 {
                ready.insert((spans[to].span_id.clone(), to));
            }
        }
    }
    let valid_count = valid.iter().filter(|v| **v).count();
    if order.len() != valid_count {
        for edge in &edges {
            if indegree[edge.from] > 0 && indegree[edge.to] > 0 {
                diagnostics.push(diag(
                    "cycle_edge_rejected",
                    &spans[edge.to].span_id,
                    Some(&spans[edge.from].span_id),
                    "edge participates in a dependency cycle and was rejected",
                ));
            }
        }
        edges.retain(|e| indegree[e.from] == 0 || indegree[e.to] == 0);
        outgoing = vec![Vec::new(); n];
        indegree = vec![0; n];
        for (ei, e) in edges.iter().enumerate() {
            outgoing[e.from].push(ei);
            indegree[e.to] += 1;
        }
        ready = indegree
            .iter()
            .enumerate()
            .filter(|(i, d)| **d == 0 && valid[*i])
            .map(|(i, _)| (spans[i].span_id.clone(), i))
            .collect();
        order.clear();
        while let Some((id, node)) = ready.iter().next().cloned() {
            ready.remove(&(id, node));
            order.push(node);
            for &ei in &outgoing[node] {
                let to = edges[ei].to;
                indegree[to] -= 1;
                if indegree[to] == 0 {
                    ready.insert((spans[to].span_id.clone(), to));
                }
            }
        }
    }
    let mut score = vec![0u64; n];
    let mut predecessor: Vec<Option<usize>> = vec![None; n];
    for &node in &order {
        if !valid[node] {
            continue;
        }
        let duration = spans[node].end_ns - spans[node].start_ns;
        score[node] = score[node].max(duration);
        for &ei in &outgoing[node] {
            let e = &edges[ei];
            let candidate = score[node]
                .saturating_add(e.wait_ns)
                .saturating_add(spans[e.to].end_ns - spans[e.to].start_ns);
            if candidate > score[e.to]
                || (candidate == score[e.to]
                    && predecessor[e.to].is_some_and(|p| spans[node].span_id < spans[p].span_id))
            {
                score[e.to] = candidate;
                predecessor[e.to] = Some(node);
            }
        }
    }
    let endpoint = order.iter().copied().max_by(|a, b| {
        score[*a]
            .cmp(&score[*b])
            .then_with(|| spans[*b].span_id.cmp(&spans[*a].span_id))
    });
    let mut path_indices = Vec::new();
    let mut cursor = endpoint;
    while let Some(i) = cursor {
        path_indices.push(i);
        cursor = predecessor[i];
    }
    path_indices.reverse();
    let path_set: BTreeSet<usize> = path_indices.iter().copied().collect();
    let critical_path_ns = endpoint.map(|i| score[i]).unwrap_or(0);
    let mut blocked_by_span = vec![0u64; spans.len()];
    for edge in &edges {
        if path_set.contains(&edge.from) && path_set.contains(&edge.to) {
            blocked_by_span[edge.to] = blocked_by_span[edge.to].saturating_add(edge.wait_ns);
        }
    }
    let mut output = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        if !valid[i] {
            continue;
        }
        let mut linked = Vec::new();
        for &edge_index in &outgoing[i] {
            let edge = &edges[edge_index];
            let critical = path_set.contains(&edge.from) && path_set.contains(&edge.to);
            linked.push(EdgeExplanation {
                from_span_id: span.span_id.clone(),
                to_span_id: spans[edge.to].span_id.clone(),
                kind: edge.kind.into(),
                wait_ns: edge.wait_ns,
                critical,
            });
        }
        linked.sort_by(|a, b| a.to_span_id.cmp(&b.to_span_id).then(a.kind.cmp(&b.kind)));
        let duration = span.end_ns - span.start_ns;
        output.push(SpanAttribution {
            span_id: span.span_id.clone(),
            name: span.name.clone(),
            self_time_ns: duration,
            blocked_time_ns: blocked_by_span[i],
            criticality_ns: if path_set.contains(&i) {
                duration.saturating_add(blocked_by_span[i])
            } else {
                0
            },
            on_critical_path: path_set.contains(&i),
            edges: linked,
        });
    }
    diagnostics.sort_by(|a, b| {
        a.code
            .cmp(&b.code)
            .then(a.span_id.cmp(&b.span_id))
            .then(a.related_span_id.cmp(&b.related_span_id))
    });
    Ok(Reconstruction {
        trace_id,
        critical_path_ns,
        critical_path: path_indices
            .iter()
            .map(|i| spans[*i].span_id.clone())
            .collect(),
        spans: output,
        diagnostics,
    })
}

struct EdgeCollector<'a> {
    spans: &'a [Span],
    valid: &'a [bool],
    ids: &'a BTreeMap<(String, String), usize>,
    skew: u64,
    max_edges: usize,
    exceeded_edge_limit: bool,
    edges: &'a mut Vec<Edge>,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl EdgeCollector<'_> {
    fn add(&mut self, to: usize, trace: &str, id: &str, kind: &'static str) {
        if let Some(&from) = self.ids.get(&(trace.to_owned(), id.to_owned())) {
            if !self.valid[from] {
                self.diagnostics.push(diag(
                    "invalid_edge_target",
                    &self.spans[to].span_id,
                    Some(id),
                    "edge target is malformed",
                ));
                return;
            }
            if from == to {
                self.diagnostics.push(diag(
                    "cycle_edge_rejected",
                    &self.spans[to].span_id,
                    Some(id),
                    "self dependency edge was rejected",
                ));
                return;
            }
            let wait = self.spans[to]
                .start_ns
                .saturating_sub(self.spans[from].end_ns);
            if self.spans[to].start_ns < self.spans[from].end_ns
                && self.spans[from].end_ns - self.spans[to].start_ns > self.skew
            {
                self.diagnostics.push(diag(
                    "clock_skew",
                    &self.spans[to].span_id,
                    Some(id),
                    "overlap exceeds configured clock-skew tolerance",
                ));
            }
            if self.edges.len() == self.max_edges {
                self.exceeded_edge_limit = true;
                return;
            }
            self.edges.push(Edge {
                from,
                to,
                kind,
                wait_ns: wait,
            });
        } else {
            self.diagnostics.push(diag(
                "missing_edge_target",
                &self.spans[to].span_id,
                Some(id),
                "parent or linked span is absent from the bounded trace",
            ));
        }
    }
}

fn diag(code: &str, span: &str, related: Option<&str>, message: &str) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        span_id: span.into(),
        related_span_id: related.map(str::to_owned),
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span(id: &str, parent: &str, start: u64, end: u64, links: Vec<SpanLink>) -> Span {
        Span {
            trace_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            span_id: id.into(),
            parent_span_id: parent.into(),
            name: id.into(),
            start_ns: start,
            end_ns: end,
            links,
            status: None,
        }
    }
    #[test]
    fn links_skew_and_missing_targets_are_reported_deterministically() {
        let doc = TraceDocument {
            resource_spans: vec![ResourceSpans {
                scope_spans: vec![ScopeSpans {
                    spans: vec![
                        span("0000000000000001", "", 0, 10, vec![]),
                        span("0000000000000002", "0000000000000001", 30, 40, vec![]),
                        span(
                            "0000000000000003",
                            "",
                            50,
                            60,
                            vec![SpanLink {
                                trace_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                                span_id: "0000000000000002".into(),
                            }],
                        ),
                        span("0000000000000004", "00000000000000ff", 70, 80, vec![]),
                    ],
                }],
            }],
        };
        let a = reconstruct(doc.clone(), Config::default()).unwrap();
        let b = reconstruct(doc, Config::default()).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.critical_path_ns, 60);
        assert!(a
            .spans
            .iter()
            .any(|s| s.span_id.ends_with("2") && s.edges.iter().any(|e| e.kind == "link")));
        assert!(a
            .diagnostics
            .iter()
            .any(|d| d.code == "missing_edge_target"));
    }

    #[test]
    fn cyclic_parent_edges_are_rejected_without_losing_the_spans() {
        let doc = TraceDocument {
            resource_spans: vec![ResourceSpans {
                scope_spans: vec![ScopeSpans {
                    spans: vec![
                        span("0000000000000001", "0000000000000002", 0, 10, vec![]),
                        span("0000000000000002", "0000000000000001", 10, 30, vec![]),
                    ],
                }],
            }],
        };
        let result = reconstruct(doc, Config::default()).unwrap();
        assert_eq!(result.spans.len(), 2);
        assert!(result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "cycle_edge_rejected"));
    }
}
