use crate::model::{Diagnostic, Span};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Parent,
    Link,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct SpanRef {
    pub trace_id: String,
    pub span_id: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct GraphNode {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: Option<String>,
    pub source_index: usize,
    pub source_line: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct GraphEdge {
    pub kind: EdgeKind,
    /// Parent edges point from the parent to the child. Link edges point from
    /// the span carrying the link to the referenced span.
    pub from: SpanRef,
    pub to: SpanRef,
    pub resolved: bool,
    pub evidence_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<BTreeMap<String, Value>>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct GraphSummary {
    pub trace_count: usize,
    pub span_count: usize,
    pub parent_edge_count: usize,
    pub link_edge_count: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TraceSummary {
    pub trace_id: String,
    pub span_count: usize,
    /// Number of weakly connected components in the resolved parent graph.
    pub parent_components: usize,
    pub root_count: usize,
    /// Includes unresolved links and links to spans in other traces.
    pub outgoing_link_count: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub findings: Vec<Diagnostic>,
    pub summary: GraphSummary,
    pub traces: Vec<TraceSummary>,
}

type SpanKey = (String, String);

/// Reconstruct parent and explicit-link relations without treating links as
/// parentage. Duplicate span identities are reported and the first input
/// record remains the canonical node for references.
pub fn build_graph(spans: &[Span]) -> Graph {
    let mut canonical: BTreeMap<SpanKey, &Span> = BTreeMap::new();
    let mut findings = Vec::new();

    for span in spans {
        let key = (span.trace_id.clone(), span.span_id.clone());
        match canonical.entry(key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(span);
            }
            std::collections::btree_map::Entry::Occupied(_) => {
                findings.push(Diagnostic {
                    code: "duplicate_span".to_owned(),
                    message: format!(
                        "span {}:{} appears more than once",
                        span.trace_id, span.span_id
                    ),
                    evidence_path: format!("spans[{}].spanId", span.index),
                    trace_id: Some(span.trace_id.clone()),
                    span_id: Some(span.span_id.clone()),
                });
            }
        }
    }

    let keys: Vec<SpanKey> = canonical.keys().cloned().collect();
    let node_index: BTreeMap<SpanKey, usize> = keys
        .iter()
        .enumerate()
        .map(|(index, key)| (key.clone(), index))
        .collect();
    let nodes: Vec<GraphNode> = keys
        .iter()
        .map(|key| {
            let span = canonical[key];
            GraphNode {
                trace_id: span.trace_id.clone(),
                span_id: span.span_id.clone(),
                parent_span_id: span.parent_span_id.clone(),
                source_index: span.index,
                source_line: span.line,
            }
        })
        .collect();

    let mut edges = Vec::new();
    let mut parent_adjacency = vec![Vec::new(); nodes.len()];
    let mut link_adjacency = vec![Vec::new(); nodes.len()];
    let mut parent_undirected = vec![Vec::new(); nodes.len()];
    let mut trace_counts: BTreeMap<String, TraceAccumulator> = BTreeMap::new();
    for node in &nodes {
        let stats = trace_counts.entry(node.trace_id.clone()).or_default();
        stats.span_count += 1;
        if node.parent_span_id.is_none() {
            stats.root_count += 1;
        }
    }

    for (source_index, key) in keys.iter().enumerate() {
        let span = canonical[key];
        if let Some(parent_span_id) = &span.parent_span_id {
            let parent_key = (span.trace_id.clone(), parent_span_id.clone());
            let parent_index = node_index.get(&parent_key).copied();
            let resolved = parent_index.is_some();
            edges.push(GraphEdge {
                kind: EdgeKind::Parent,
                from: SpanRef {
                    trace_id: span.trace_id.clone(),
                    span_id: parent_span_id.clone(),
                },
                to: SpanRef {
                    trace_id: span.trace_id.clone(),
                    span_id: span.span_id.clone(),
                },
                resolved,
                evidence_path: format!("spans[{}].parentSpanId", span.index),
                attributes: None,
            });
            if let Some(parent_index) = parent_index {
                parent_adjacency[parent_index].push(source_index);
                parent_undirected[parent_index].push(source_index);
                parent_undirected[source_index].push(parent_index);
            } else {
                findings.push(Diagnostic {
                    code: "missing_parent".to_owned(),
                    message: format!(
                        "parent span {} is not present in trace {}",
                        parent_span_id, span.trace_id
                    ),
                    evidence_path: format!("spans[{}].parentSpanId", span.index),
                    trace_id: Some(span.trace_id.clone()),
                    span_id: Some(span.span_id.clone()),
                });
            }
        }

        for (link_index, link) in span.links.iter().enumerate() {
            let target_key = (link.trace_id.clone(), link.span_id.clone());
            let target_index = node_index.get(&target_key).copied();
            let resolved = target_index.is_some();
            let evidence_path = format!("spans[{}].links[{link_index}].spanContext", span.index);
            edges.push(GraphEdge {
                kind: EdgeKind::Link,
                from: SpanRef {
                    trace_id: span.trace_id.clone(),
                    span_id: span.span_id.clone(),
                },
                to: SpanRef {
                    trace_id: link.trace_id.clone(),
                    span_id: link.span_id.clone(),
                },
                resolved,
                evidence_path: evidence_path.clone(),
                attributes: Some(link.attributes.clone()),
            });

            if let Some(target_index) = target_index {
                link_adjacency[source_index].push(target_index);
            } else {
                findings.push(Diagnostic {
                    code: "dangling_link".to_owned(),
                    message: format!(
                        "linked span {}:{} is not present in the input",
                        link.trace_id, link.span_id
                    ),
                    evidence_path: evidence_path.clone(),
                    trace_id: Some(span.trace_id.clone()),
                    span_id: Some(span.span_id.clone()),
                });
            }

            if link.trace_id != span.trace_id {
                findings.push(Diagnostic {
                    code: "cross_trace_link".to_owned(),
                    message: format!(
                        "link targets trace {} from trace {}",
                        link.trace_id, span.trace_id
                    ),
                    evidence_path,
                    trace_id: Some(span.trace_id.clone()),
                    span_id: Some(span.span_id.clone()),
                });
            }

            trace_counts
                .entry(span.trace_id.clone())
                .or_default()
                .outgoing_link_count += 1;
        }
    }

    add_cycle_findings(
        &parent_adjacency,
        EdgeKind::Parent,
        &nodes,
        &node_index,
        &edges,
        &mut findings,
    );
    add_cycle_findings(
        &link_adjacency,
        EdgeKind::Link,
        &nodes,
        &node_index,
        &edges,
        &mut findings,
    );

    let component_counts = weak_component_counts(&parent_undirected);
    for (node_index, node) in nodes.iter().enumerate() {
        trace_counts
            .entry(node.trace_id.clone())
            .or_default()
            .parent_component_count += usize::from(component_counts[node_index]);
    }

    edges.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.from.cmp(&right.from))
            .then_with(|| left.to.cmp(&right.to))
            .then_with(|| left.evidence_path.cmp(&right.evidence_path))
            .then_with(|| left.resolved.cmp(&right.resolved))
    });
    findings.sort_by(|left, right| {
        left.evidence_path
            .cmp(&right.evidence_path)
            .then_with(|| left.code.cmp(&right.code))
            .then_with(|| left.trace_id.cmp(&right.trace_id))
            .then_with(|| left.span_id.cmp(&right.span_id))
            .then_with(|| left.message.cmp(&right.message))
    });

    let traces: Vec<TraceSummary> = trace_counts
        .into_iter()
        .map(|(trace_id, stats)| TraceSummary {
            trace_id,
            span_count: stats.span_count,
            parent_components: stats.parent_component_count,
            root_count: stats.root_count,
            outgoing_link_count: stats.outgoing_link_count,
        })
        .collect();
    let summary = GraphSummary {
        trace_count: traces.len(),
        span_count: nodes.len(),
        parent_edge_count: edges
            .iter()
            .filter(|edge| edge.kind == EdgeKind::Parent)
            .count(),
        link_edge_count: edges
            .iter()
            .filter(|edge| edge.kind == EdgeKind::Link)
            .count(),
    };

    Graph {
        nodes,
        edges,
        findings,
        summary,
        traces,
    }
}

#[derive(Default)]
struct TraceAccumulator {
    span_count: usize,
    parent_component_count: usize,
    root_count: usize,
    outgoing_link_count: usize,
}

fn add_cycle_findings(
    adjacency: &[Vec<usize>],
    kind: EdgeKind,
    nodes: &[GraphNode],
    node_index: &BTreeMap<SpanKey, usize>,
    edges: &[GraphEdge],
    findings: &mut Vec<Diagnostic>,
) {
    let components = strongly_connected_components(adjacency);
    let mut component_for_node = vec![usize::MAX; nodes.len()];
    let mut cyclic_components = Vec::with_capacity(components.len());
    for (component_id, component) in components.iter().enumerate() {
        for node in component {
            component_for_node[*node] = component_id;
        }
        let cyclic = component.len() > 1
            || component
                .first()
                .is_some_and(|node| adjacency[*node].contains(node));
        cyclic_components.push(cyclic);
    }

    let mut evidence_by_component: Vec<Option<String>> = vec![None; components.len()];
    for edge in edges
        .iter()
        .filter(|edge| edge.kind == kind && edge.resolved)
    {
        let from_key = (edge.from.trace_id.clone(), edge.from.span_id.clone());
        let to_key = (edge.to.trace_id.clone(), edge.to.span_id.clone());
        let (Some(from), Some(to)) = (node_index.get(&from_key), node_index.get(&to_key)) else {
            continue;
        };
        let component_id = component_for_node[*from];
        if component_id == component_for_node[*to] && cyclic_components[component_id] {
            let evidence = &mut evidence_by_component[component_id];
            if evidence
                .as_ref()
                .is_none_or(|existing| edge.evidence_path.as_str() < existing.as_str())
            {
                *evidence = Some(edge.evidence_path.clone());
            }
        }
    }

    for (component_id, component) in components.into_iter().enumerate() {
        if !cyclic_components[component_id] {
            continue;
        }
        let evidence_path = evidence_by_component[component_id]
            .clone()
            .unwrap_or_else(|| "spans[0]".to_owned());
        let node_descriptions = component
            .iter()
            .map(|index| format!("{}:{}", nodes[*index].trace_id, nodes[*index].span_id))
            .collect::<Vec<_>>()
            .join(", ");
        let first = component.first().map(|index| &nodes[*index]);
        findings.push(Diagnostic {
            code: match kind {
                EdgeKind::Parent => "parent_cycle",
                EdgeKind::Link => "link_cycle",
            }
            .to_owned(),
            message: format!("{} cycle among spans: {node_descriptions}", kind_name(kind)),
            evidence_path,
            trace_id: first.map(|node| node.trace_id.clone()),
            span_id: first.map(|node| node.span_id.clone()),
        });
    }
}

fn kind_name(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Parent => "parentage",
        EdgeKind::Link => "link",
    }
}

/// Iterative Kosaraju traversal avoids recursion proportional to trace size.
fn strongly_connected_components(adjacency: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut visited = vec![false; adjacency.len()];
    let mut finish_order = Vec::with_capacity(adjacency.len());
    for root in 0..adjacency.len() {
        if visited[root] {
            continue;
        }
        visited[root] = true;
        let mut stack = vec![(root, 0usize)];
        while let Some((node, next_edge)) = stack.last_mut() {
            if *next_edge < adjacency[*node].len() {
                let target = adjacency[*node][*next_edge];
                *next_edge += 1;
                if !visited[target] {
                    visited[target] = true;
                    stack.push((target, 0));
                }
            } else {
                finish_order.push(*node);
                stack.pop();
            }
        }
    }

    let mut reverse = vec![Vec::new(); adjacency.len()];
    for (source, targets) in adjacency.iter().enumerate() {
        for target in targets {
            reverse[*target].push(source);
        }
    }

    visited.fill(false);
    let mut components = Vec::new();
    for root in finish_order.into_iter().rev() {
        if visited[root] {
            continue;
        }
        visited[root] = true;
        let mut stack = vec![root];
        let mut component = Vec::new();
        while let Some(node) = stack.pop() {
            component.push(node);
            for target in &reverse[node] {
                if !visited[*target] {
                    visited[*target] = true;
                    stack.push(*target);
                }
            }
        }
        component.sort_unstable();
        components.push(component);
    }
    components
}

fn weak_component_counts(adjacency: &[Vec<usize>]) -> Vec<bool> {
    let mut visited = vec![false; adjacency.len()];
    let mut component_start = vec![false; adjacency.len()];
    let mut reverse = vec![Vec::new(); adjacency.len()];
    for (source, targets) in adjacency.iter().enumerate() {
        for target in targets {
            reverse[*target].push(source);
        }
    }

    for root in 0..adjacency.len() {
        if visited[root] {
            continue;
        }
        component_start[root] = true;
        visited[root] = true;
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            for target in adjacency[node].iter().chain(&reverse[node]) {
                if !visited[*target] {
                    visited[*target] = true;
                    stack.push(*target);
                }
            }
        }
    }
    component_start
}
