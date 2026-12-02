use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    pub digest: String,
    pub size: u64,
    pub media_type: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NodeKind {
    Manifest { references: Vec<Descriptor> },
    Index { references: Vec<Descriptor> },
    Blob,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Node {
    pub digest: String,
    pub size: u64,
    pub kind: NodeKind,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Inventory {
    pub tags: BTreeMap<String, String>,
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Diagnostic {
    pub kind: String,
    pub from: Option<String>,
    pub digest: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Plan {
    pub reachable: Vec<String>,
    pub orphaned: Vec<String>,
    pub deletion_order: Vec<Descriptor>,
    pub reclaimable_bytes: u64,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn analyze(inventory: &Inventory, max_nodes: usize) -> Result<Plan, String> {
    if inventory.nodes.len() > max_nodes {
        return Err(format!("inventory has more than {max_nodes} nodes"));
    }
    let mut nodes = BTreeMap::new();
    for node in &inventory.nodes {
        validate_digest(&node.digest)?;
        if nodes.insert(node.digest.clone(), node).is_some() {
            return Err(format!("duplicate node digest {}", node.digest));
        }
        for descriptor in references(&node.kind) {
            validate_digest(&descriptor.digest)?;
        }
    }
    for digest in inventory.tags.values() { validate_digest(digest)?; }

    let mut reachable = BTreeSet::new();
    let mut active = BTreeSet::new();
    let mut diagnostics = BTreeSet::new();
    for digest in inventory.tags.values() {
        visit(digest, None, &nodes, &mut reachable, &mut active, &mut diagnostics);
    }
    let orphaned: Vec<_> = nodes.keys().filter(|d| !reachable.contains(*d)).cloned().collect();
    let mut deletion_order: Vec<_> = orphaned.iter().map(|digest| {
        let node = nodes[digest]; Descriptor { digest: digest.clone(), size: node.size, media_type: node.kind.media_type().into() }
    }).collect();
    deletion_order.sort_by(|a, b| (kind_rank(&nodes[&a.digest].kind), &a.digest).cmp(&(kind_rank(&nodes[&b.digest].kind), &b.digest)));
    let reclaimable_bytes = deletion_order.iter().fold(0u64, |sum, d| sum.saturating_add(d.size));
    Ok(Plan { reachable: reachable.into_iter().collect(), orphaned, deletion_order, reclaimable_bytes, diagnostics: diagnostics.into_iter().collect() })
}

impl NodeKind {
    fn media_type(&self) -> &'static str { match self { Self::Manifest { .. } => "application/vnd.oci.image.manifest.v1+json", Self::Index { .. } => "application/vnd.oci.image.index.v1+json", Self::Blob => "application/octet-stream" } }
}
fn references(kind: &NodeKind) -> &[Descriptor] { match kind { NodeKind::Manifest { references } | NodeKind::Index { references } => references, NodeKind::Blob => &[] } }
fn kind_rank(kind: &NodeKind) -> u8 { match kind { NodeKind::Manifest { .. } | NodeKind::Index { .. } => 0, NodeKind::Blob => 1 } }
fn validate_digest(digest: &str) -> Result<(), String> {
    let hex = digest.strip_prefix("sha256:").ok_or_else(|| format!("unsupported digest {digest}"))?;
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) { return Err(format!("invalid digest {digest}")); }
    Ok(())
}
fn visit(digest: &str, from: Option<&str>, nodes: &BTreeMap<String, &Node>, reachable: &mut BTreeSet<String>, active: &mut BTreeSet<String>, diagnostics: &mut BTreeSet<Diagnostic>) {
    if active.contains(digest) {
        diagnostics.insert(Diagnostic { kind: "cycle".into(), from: from.map(str::to_owned), digest: digest.into() });
        return;
    }
    if reachable.contains(digest) { return; }
    let Some(node) = nodes.get(digest) else {
        diagnostics.insert(Diagnostic { kind: "missing_reference".into(), from: from.map(str::to_owned), digest: digest.into() });
        return;
    };
    reachable.insert(digest.into());
    active.insert(digest.into());
    for descriptor in references(&node.kind) { visit(&descriptor.digest, Some(digest), nodes, reachable, active, diagnostics); }
    active.remove(digest);
}

pub fn analyze_file(path: &Path, max_nodes: usize) -> Result<Plan, String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let inventory: Inventory = serde_json::from_slice(&bytes).map_err(|error| format!("invalid inventory JSON: {error}"))?;
    analyze(&inventory, max_nodes)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(n: char) -> String { let digit = char::from_digit((n as u32 - 'a' as u32 + 10) % 16, 16).unwrap(); format!("sha256:{}{}", digit, "0".repeat(63)) }
    #[test]
    fn nested_roots_preserve_shared_blobs_and_report_bad_edges() {
        let inventory = Inventory { tags: BTreeMap::from([("stable".into(), d('a'))]), nodes: vec![
            Node { digest: d('a'), size: 10, kind: NodeKind::Index { references: vec![Descriptor { digest: d('b'), size: 8, media_type: "manifest".into() }] } },
            Node { digest: d('b'), size: 8, kind: NodeKind::Manifest { references: vec![Descriptor { digest: d('c'), size: 4, media_type: "blob".into() }, Descriptor { digest: d('d'), size: 9, media_type: "blob".into() }, Descriptor { digest: d('e'), size: 2, media_type: "manifest".into() }] } },
            Node { digest: d('c'), size: 4, kind: NodeKind::Blob }, Node { digest: d('d'), size: 9, kind: NodeKind::Blob },
            Node { digest: d('e'), size: 2, kind: NodeKind::Manifest { references: vec![Descriptor { digest: d('b'), size: 8, media_type: "manifest".into() }, Descriptor { digest: d('f'), size: 1, media_type: "blob".into() }] } },
            Node { digest: d('z'), size: 7, kind: NodeKind::Blob },
        ] };
        let plan = analyze(&inventory, 20).unwrap();
        assert!([d('a'), d('b'), d('c'), d('d'), d('e')].iter().all(|x| plan.reachable.contains(x)));
        assert_eq!(plan.deletion_order.iter().map(|x| x.digest.as_str()).collect::<Vec<_>>(), vec![d('z')]);
        assert_eq!(plan.reclaimable_bytes, 7);
        assert!(plan.diagnostics.iter().any(|x| x.kind == "cycle"));
        assert!(plan.diagnostics.iter().any(|x| x.kind == "missing_reference"));
    }
}
