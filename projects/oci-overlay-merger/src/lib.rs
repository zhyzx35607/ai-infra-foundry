use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_LINE_BYTES: usize = 64 * 1024;
pub const MAX_ENTRIES: usize = 100_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EntryType {
    File,
    Directory,
    Symlink,
    Hardlink,
    Whiteout,
    Opaque,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LayerEntry {
    pub layer: u32,
    pub path: String,
    #[serde(rename = "type")]
    pub kind: EntryType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Node {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: EntryType,
    pub layer: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub layer: u32,
    pub path: String,
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayResult {
    pub entries: Vec<Node>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn normalize_path(path: &str) -> Result<String, String> {
    if path.is_empty() || path.contains('\\') || path.as_bytes().contains(&0) {
        return Err("path is empty or contains a forbidden character".into());
    }
    if path.starts_with('/') {
        return Err("absolute paths are not allowed".into());
    }
    let mut parts = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => return Err("parent traversal is not allowed".into()),
            _ => parts.push(component),
        }
    }
    if parts.is_empty() {
        return Err("path resolves to the layer root".into());
    }
    Ok(parts.join("/"))
}

pub fn parse_jsonl(bytes: &[u8]) -> Result<Vec<LayerEntry>, String> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(format!("manifest exceeds {MAX_MANIFEST_BYTES} byte limit"));
    }
    let mut entries = Vec::new();
    for (index, raw) in bytes.split(|b| *b == b'\n').enumerate() {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.iter().all(u8::is_ascii_whitespace) { continue; }
        if line.len() > MAX_LINE_BYTES { return Err(format!("line {} exceeds {MAX_LINE_BYTES} byte limit", index + 1)); }
        if entries.len() >= MAX_ENTRIES { return Err(format!("manifest exceeds {MAX_ENTRIES} entry limit")); }
        let mut entry: LayerEntry = serde_json::from_slice(line).map_err(|e| format!("line {}: invalid entry: {e}", index + 1))?;
        entry.path = normalize_path(&entry.path).map_err(|e| format!("line {}: {e}", index + 1))?;
        if let Some(target) = &entry.target {
            if matches!(entry.kind, EntryType::Hardlink) {
                entry.target = Some(normalize_path(target).map_err(|e| format!("line {}: invalid hardlink target: {e}", index + 1))?);
            } else if matches!(entry.kind, EntryType::Symlink) && (target.is_empty() || target.contains('\0')) {
                return Err(format!("line {}: invalid symlink target", index + 1));
            }
        }
        let needs_target = matches!(entry.kind, EntryType::Hardlink | EntryType::Symlink);
        if needs_target != entry.target.is_some() { return Err(format!("line {}: {} entries require a target and other entries forbid one", index + 1, if needs_target { "link" } else { "non-link" })); }
        if matches!(entry.kind, EntryType::Whiteout | EntryType::Opaque) {
            return Err(format!("line {}: whiteouts are derived from OCI marker paths, not declared as entry types", index + 1));
        }
        entries.push(entry);
    }
    Ok(entries)
}

fn ancestors(path: &str) -> impl Iterator<Item = String> + '_ {
    path.match_indices('/').map(|(i, _)| path[..i].to_owned())
}
fn is_under(path: &str, parent: &str) -> bool {
    path.len() > parent.len() && path.starts_with(parent) && path.as_bytes().get(parent.len()) == Some(&b'/')
}
fn remove_tree(nodes: &mut BTreeMap<String, Node>, path: &str, include_self: bool) {
    nodes.retain(|candidate, _| !(include_self && candidate == path) && !is_under(candidate, path));
}
fn diag(ds: &mut Vec<Diagnostic>, layer: u32, path: &str, code: &str, message: &str) {
    ds.push(Diagnostic { layer, path: path.into(), code: code.into(), message: message.into() });
}

pub fn apply_layers(entries: &[LayerEntry]) -> OverlayResult {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| a.layer.cmp(&b.layer).then(a.path.cmp(&b.path)).then(format!("{:?}", a.kind).cmp(&format!("{:?}", b.kind))));
    let mut nodes = BTreeMap::<String, Node>::new();
    let mut diagnostics = Vec::new();
    let mut seen = BTreeSet::new();
    let mut index = 0;
    while index < sorted.len() {
        let layer = sorted[index].layer;
        let end = sorted[index..].iter().position(|e| e.layer != layer).map_or(sorted.len(), |offset| index + offset);
        let group = &sorted[index..end];
        let mut whiteouts = Vec::new();
        let mut opaque = Vec::new();
        let mut ordinary = Vec::new();
        for e in group {
            if !seen.insert((e.layer, e.path.clone())) { diag(&mut diagnostics, layer, &e.path, "duplicate_entry", "multiple entries target the same path in one layer"); }
            let basename = e.path.rsplit('/').next().unwrap_or(&e.path);
            if basename == ".wh..wh..opq" {
                opaque.push(e.path.rsplit_once('/').map_or(String::new(), |(p, _)| p.to_owned()));
            } else if let Some(victim) = basename.strip_prefix(".wh.") {
                if victim.is_empty() { diag(&mut diagnostics, layer, &e.path, "invalid_whiteout", "whiteout marker has an empty victim name"); }
                else { let parent = e.path.rsplit_once('/').map_or(String::new(), |(p, _)| p.to_owned()); whiteouts.push(if parent.is_empty() { victim.to_owned() } else { format!("{parent}/{victim}") }); }
            } else { ordinary.push(e); }
        }
        for dir in opaque {
            let children: Vec<String> = nodes.keys().filter(|p| if dir.is_empty() { !p.contains('/') } else { is_under(p, &dir) }).cloned().collect();
            for child in children { nodes.remove(&child); }
        }
        for victim in whiteouts { remove_tree(&mut nodes, &victim, true); }
        ordinary.sort_by(|a, b| a.path.cmp(&b.path));
        for e in ordinary {
            let mut blocked = false;
            for parent in ancestors(&e.path) {
                if nodes.get(&parent).is_some_and(|n| n.kind != EntryType::Directory) {
                    diag(&mut diagnostics, layer, &e.path, "ancestor_not_directory", "entry has a non-directory ancestor");
                    blocked = true;
                    break;
                }
            }
            if blocked { continue; }
            if let Some(old) = nodes.get(&e.path) {
                if old.kind != e.kind { diag(&mut diagnostics, layer, &e.path, "path_type_replacement", "entry replaces an existing path with a different type"); }
                else if old.layer < layer { diag(&mut diagnostics, old.layer, &e.path, "hidden_by_later_layer", "entry is hidden by a later layer"); }
            }
            if e.kind != EntryType::Directory || nodes.get(&e.path).is_some_and(|n| n.kind != EntryType::Directory) {
                remove_tree(&mut nodes, &e.path, false);
            }
            nodes.insert(e.path.clone(), Node { path: e.path.clone(), kind: e.kind.clone(), layer, target: e.target.clone() });
        }
        index = end;
    }
    for node in nodes.values() {
        if node.kind == EntryType::Hardlink {
            let valid = node.target.as_ref().and_then(|p| nodes.get(p)).is_some_and(|target| target.kind == EntryType::File);
            if !valid { diag(&mut diagnostics, node.layer, &node.path, "invalid_hardlink", "hardlink target is missing or is not a regular file in the effective view"); }
        }
    }
    diagnostics.sort_by(|a,b| a.layer.cmp(&b.layer).then(a.path.cmp(&b.path)).then(a.code.cmp(&b.code)).then(a.message.cmp(&b.message)));
    OverlayResult { entries: nodes.into_values().collect(), diagnostics }
}
