//! Module and mutable-state layout checks for snapshot restore planning.

use crate::schema::{GlobalState, HostHandle, Snapshot, TableSnapshot};
use crate::Limits;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Deterministic compatibility result. Every diagnostic is ordered by category
/// and then by stable index or handle id.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub compatible: bool,
    pub diagnostics: Vec<String>,
}

/// Compare the declared layouts needed to restore `after` over `before`.
/// Captured values, page counts, table lengths, dropped flags, and handle payloads
/// are state and may change; their schemas and index/type constraints may not.
pub fn validate_compatible(before: &Snapshot, after: &Snapshot) -> CompatibilityReport {
    let mut diagnostics = Vec::new();
    validate_snapshot("before", before, &mut diagnostics);
    validate_snapshot("after", after, &mut diagnostics);
    if !diagnostics.is_empty() {
        return CompatibilityReport {
            compatible: false,
            diagnostics,
        };
    }

    if before.format_version != after.format_version {
        diagnostics.push(format!(
            "snapshot format version differs ({} vs {})",
            before.format_version, after.format_version
        ));
    }
    if before.module.fingerprint != after.module.fingerprint {
        diagnostics.push("module fingerprint differs".into());
    }

    let left = &before.memory;
    let right = &after.memory;
    if left.index != right.index {
        diagnostics.push(format!(
            "memory index differs ({} vs {})",
            left.index, right.index
        ));
    }
    if left.page_size != right.page_size {
        diagnostics.push(format!(
            "memory page size differs ({} vs {})",
            left.page_size, right.page_size
        ));
    }
    if left.minimum_pages != right.minimum_pages {
        diagnostics.push(format!(
            "memory minimum differs ({} vs {})",
            left.minimum_pages, right.minimum_pages
        ));
    }
    if left.maximum_pages != right.maximum_pages {
        diagnostics.push(format!(
            "memory maximum differs ({:?} vs {:?})",
            left.maximum_pages, right.maximum_pages
        ));
    }

    compare_globals(&before.globals, &after.globals, &mut diagnostics);
    compare_tables(&before.tables, &after.tables, &mut diagnostics);
    compare_data_segments(
        &before.data_segments,
        &after.data_segments,
        &mut diagnostics,
    );
    compare_handles(&before.handles, &after.handles, &mut diagnostics);

    CompatibilityReport {
        compatible: diagnostics.is_empty(),
        diagnostics,
    }
}

fn validate_snapshot(label: &str, snapshot: &Snapshot, diagnostics: &mut Vec<String>) {
    if let Err(error) = snapshot.validate(&Limits::default()) {
        diagnostics.push(format!("{label} snapshot is invalid: {error}"));
    }
}

fn compare_globals(before: &[GlobalState], after: &[GlobalState], diagnostics: &mut Vec<String>) {
    let before = before
        .iter()
        .map(|global| (global.index, global))
        .collect::<BTreeMap<_, _>>();
    let after = after
        .iter()
        .map(|global| (global.index, global))
        .collect::<BTreeMap<_, _>>();
    for index in before
        .keys()
        .chain(after.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        match (before.get(&index), after.get(&index)) {
            (None, Some(_)) => diagnostics.push(format!("global {index} was added")),
            (Some(_), None) => diagnostics.push(format!("global {index} was removed")),
            (Some(left), Some(right)) => {
                if left.value.value_type() != right.value.value_type() {
                    diagnostics.push(format!("global {index} value type differs"));
                }
                if left.mutable != right.mutable {
                    diagnostics.push(format!("global {index} mutability differs"));
                }
            }
            (None, None) => unreachable!("index came from one of the maps"),
        }
    }
}

fn compare_tables(
    before: &[TableSnapshot],
    after: &[TableSnapshot],
    diagnostics: &mut Vec<String>,
) {
    let before = before
        .iter()
        .map(|table| (table.index, table))
        .collect::<BTreeMap<_, _>>();
    let after = after
        .iter()
        .map(|table| (table.index, table))
        .collect::<BTreeMap<_, _>>();
    for index in before
        .keys()
        .chain(after.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        match (before.get(&index), after.get(&index)) {
            (None, Some(_)) => diagnostics.push(format!("table {index} was added")),
            (Some(_), None) => diagnostics.push(format!("table {index} was removed")),
            (Some(left), Some(right)) => compare_table_layout(left, right, diagnostics),
            (None, None) => unreachable!("index came from one of the maps"),
        }
    }
}

fn compare_table_layout(
    left: &TableSnapshot,
    right: &TableSnapshot,
    diagnostics: &mut Vec<String>,
) {
    let index = left.index;
    if left.element_type != right.element_type {
        diagnostics.push(format!("table {index} element type differs"));
    }
    if left.minimum != right.minimum {
        diagnostics.push(format!("table {index} minimum differs"));
    }
    if left.maximum != right.maximum {
        diagnostics.push(format!("table {index} maximum differs"));
    }
}

fn compare_data_segments(
    before: &[crate::schema::DataSegment],
    after: &[crate::schema::DataSegment],
    diagnostics: &mut Vec<String>,
) {
    let before = before
        .iter()
        .map(|segment| (segment.index, segment))
        .collect::<BTreeMap<_, _>>();
    let after = after
        .iter()
        .map(|segment| (segment.index, segment))
        .collect::<BTreeMap<_, _>>();
    for index in before
        .keys()
        .chain(after.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        match (before.get(&index), after.get(&index)) {
            (None, Some(_)) => diagnostics.push(format!("data segment {index} was added")),
            (Some(_), None) => diagnostics.push(format!("data segment {index} was removed")),
            (Some(left), Some(right)) => {
                if left.mode != right.mode {
                    diagnostics.push(format!("data segment {index} mode differs"));
                }
                if left.memory_index != right.memory_index {
                    diagnostics.push(format!("data segment {index} memory target differs"));
                }
                if left.offset != right.offset {
                    diagnostics.push(format!("data segment {index} offset differs"));
                }
            }
            (None, None) => unreachable!("index came from one of the maps"),
        }
    }
}

fn compare_handles(before: &[HostHandle], after: &[HostHandle], diagnostics: &mut Vec<String>) {
    let before = before
        .iter()
        .map(|handle| (handle.id.as_str(), handle))
        .collect::<BTreeMap<_, _>>();
    let after = after
        .iter()
        .map(|handle| (handle.id.as_str(), handle))
        .collect::<BTreeMap<_, _>>();
    for id in before
        .keys()
        .chain(after.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        if let (Some(left), Some(right)) = (before.get(id), after.get(id)) {
            if left.owner != right.owner || left.kind != right.kind {
                diagnostics.push(format!("host handle {id} ownership or kind differs"));
            }
            if left.transferable != right.transferable {
                diagnostics.push(format!("host handle {id} transferability differs"));
            }
        }
    }
}
