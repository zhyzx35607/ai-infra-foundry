use serde::Serialize;
use std::collections::HashMap;

const MAGIC: &[u8; 4] = b"BTPG";
const VERSION: u16 = 1;
const FILE_HEADER: usize = 16;
const PAGE_HEADER: usize = 28;
const SLOT_SIZE: usize = 12;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_pages: usize,
    pub max_slots_per_page: usize,
    pub max_diagnostics: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_pages: 65_536,
            max_slots_per_page: 65_536,
            max_diagnostics: 4096,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub format_version: u16,
    pub page_size: u32,
    pub page_count: u32,
    pub pages: Vec<PageSummary>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Serialize)]
pub struct PageSummary {
    pub page_id: u32,
    pub kind: String,
    pub level: u8,
    pub slot_count: u16,
    pub free_bytes: u32,
    pub occupancy_percent: f64,
    pub children: Vec<u32>,
}

#[derive(Debug, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub offset: usize,
    pub page_id: Option<u32>,
    pub message: String,
}

struct Entry {
    key: Vec<u8>,
    child: Option<u32>,
    offset: usize,
}
struct ParsedPage {
    summary: PageSummary,
    entries: Vec<Entry>,
    offset: usize,
}

fn read_u16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

pub fn inspect(data: &[u8], limits: Limits) -> Result<Report, String> {
    if data.len() > limits.max_bytes {
        return Err(format!("input exceeds limit of {} bytes", limits.max_bytes));
    }
    if data.len() < FILE_HEADER {
        return Err("truncated file header at byte 0".into());
    }
    if &data[..4] != MAGIC {
        return Err("invalid magic at byte 0".into());
    }
    let version = read_u16(data, 4).ok_or("truncated version")?;
    if version != VERSION {
        return Err(format!("unsupported format version {version} at byte 4"));
    }
    let page_size = read_u32(data, 8).ok_or("truncated page size")?;
    let page_count = read_u32(data, 12).ok_or("truncated page count")?;
    if page_size < PAGE_HEADER as u32 || page_size > limits.max_bytes as u32 {
        return Err("invalid page size at byte 8".into());
    }
    if page_count as usize > limits.max_pages {
        return Err("page count exceeds configured limit at byte 12".into());
    }
    let total = (page_size as usize)
        .checked_mul(page_count as usize)
        .and_then(|n| n.checked_add(FILE_HEADER))
        .ok_or("file size arithmetic overflow")?;
    if total > data.len() {
        return Err(format!(
            "truncated page data: expected {total} bytes, got {}",
            data.len()
        ));
    }
    let mut diagnostics = Vec::new();
    let mut pages = Vec::new();
    let mut ids = HashMap::new();
    for index in 0..page_count as usize {
        let base = FILE_HEADER + index * page_size as usize;
        let Some(id) = read_u32(data, base) else {
            break;
        };
        let kind = data.get(base + 4).copied().unwrap_or(255);
        let level = data.get(base + 5).copied().unwrap_or(0);
        let count = read_u16(data, base + 6).unwrap_or(0);
        let free = read_u32(data, base + 8).unwrap_or(0);
        let min = data.get(base + 12).copied().unwrap_or(0) as usize;
        let max = data.get(base + 13).copied().unwrap_or(100) as usize;
        let low_len = read_u16(data, base + 14).unwrap_or(0) as usize;
        let high_len = read_u16(data, base + 16).unwrap_or(0) as usize;
        let mut summary = PageSummary {
            page_id: id,
            kind: if kind == 0 {
                "leaf"
            } else if kind == 1 {
                "internal"
            } else {
                "invalid"
            }
            .into(),
            level,
            slot_count: count,
            free_bytes: free,
            occupancy_percent: 0.0,
            children: Vec::new(),
        };
        let right_child = read_u32(data, base + 24).unwrap_or(u32::MAX);
        ids.insert(id, index);
        let mut entries = Vec::new();
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        let mut cursor = base + PAGE_HEADER;
        for boundary_len in [low_len, high_len] {
            if boundary_len > 0 {
                if let Some(end) = cursor.checked_add(boundary_len) {
                    if end <= base + page_size as usize {
                        spans.push((cursor - base, end - base, cursor));
                        cursor = end;
                    } else {
                        push_diag(
                            &mut diagnostics,
                            limits,
                            "invalid_offset",
                            cursor,
                            Some(id),
                            "boundary key extends beyond page",
                        );
                    }
                }
            }
        }
        let dir_end = base
            .checked_add(PAGE_HEADER)
            .and_then(|v| v.checked_add((count as usize).checked_mul(SLOT_SIZE)?));
        if count as usize > limits.max_slots_per_page {
            push_diag(
                &mut diagnostics,
                limits,
                "limit_exceeded",
                base + 6,
                Some(id),
                "slot count exceeds configured limit",
            );
        }
        if dir_end.is_none_or(|v| v > base + page_size as usize) {
            push_diag(
                &mut diagnostics,
                limits,
                "truncated_directory",
                base + PAGE_HEADER,
                Some(id),
                "slot directory extends beyond page",
            );
        }
        let usable_count = if count as usize > limits.max_slots_per_page {
            0
        } else {
            count as usize
        };
        let mut previous: Option<Vec<u8>> = None;
        for slot in 0..usable_count {
            let slot_at = base + PAGE_HEADER + slot * SLOT_SIZE;
            let off = read_u32(data, slot_at).unwrap_or(u32::MAX) as usize;
            let len = read_u16(data, slot_at + 4).unwrap_or(0) as usize;
            let child_raw = read_u32(data, slot_at + 8).unwrap_or(u32::MAX);
            let end = off.checked_add(len);
            if off < dir_end.unwrap_or(base + page_size as usize) - base
                || end.is_none_or(|v| v > page_size as usize)
            {
                push_diag(
                    &mut diagnostics,
                    limits,
                    "invalid_offset",
                    slot_at,
                    Some(id),
                    "slot key range is outside page payload",
                );
                continue;
            }
            let end = end.unwrap_or(off);
            for (start2, end2, _) in &spans {
                if off < *end2 && *start2 < end {
                    push_diag(
                        &mut diagnostics,
                        limits,
                        "overlap",
                        slot_at,
                        Some(id),
                        "slot overlaps boundary key",
                    );
                }
            }
            if spans.iter().any(|(a, b, _)| off < *b && *a < end) {
                continue;
            }
            spans.push((off, end, slot_at));
            let absolute = base + off;
            let Some(key) = data.get(absolute..base + end).map(<[u8]>::to_vec) else {
                continue;
            };
            if let Some(prev) = &previous {
                if prev >= &key {
                    push_diag(
                        &mut diagnostics,
                        limits,
                        "ordering",
                        slot_at,
                        Some(id),
                        "keys are not strictly increasing",
                    );
                }
            }
            previous = Some(key.clone());
            let child = if kind == 1 { Some(child_raw) } else { None };
            if let Some(child_id) = child {
                summary.children.push(child_id);
            }
            entries.push(Entry {
                key,
                child,
                offset: slot_at,
            });
        }
        if kind == 1 {
            summary.children.push(right_child);
        }
        spans.sort_by_key(|v| v.0);
        for pair in spans.windows(2) {
            if pair[0].1 > pair[1].0 {
                push_diag(
                    &mut diagnostics,
                    limits,
                    "overlap",
                    pair[1].2,
                    Some(id),
                    "page regions overlap",
                );
            }
        }
        let payload = page_size as usize - PAGE_HEADER - (count as usize).saturating_mul(SLOT_SIZE);
        let used = spans
            .iter()
            .map(|(a, b, _)| b.saturating_sub(*a))
            .sum::<usize>();
        summary.occupancy_percent = if payload == 0 {
            100.0
        } else {
            (used as f64 * 100.0 / payload as f64).min(100.0)
        };
        if summary.occupancy_percent < min as f64 || summary.occupancy_percent > max as f64 {
            push_diag(
                &mut diagnostics,
                limits,
                "occupancy",
                base + 12,
                Some(id),
                "page occupancy is outside configured bounds",
            );
        }
        if kind > 1 {
            push_diag(
                &mut diagnostics,
                limits,
                "invalid_page_kind",
                base + 4,
                Some(id),
                "page kind must be leaf or internal",
            );
        }
        pages.push(ParsedPage {
            summary,
            entries,
            offset: base,
        });
    }
    for page in &pages {
        let internal = page.summary.kind == "internal";
        if internal && page.summary.children.len() != page.entries.len() + 1 {
            push_diag(
                &mut diagnostics,
                limits,
                "separator_count",
                page.offset + 6,
                Some(page.summary.page_id),
                "internal page requires one more child reference than separators",
            );
        }
        if !internal && !page.summary.children.is_empty() {
            push_diag(
                &mut diagnostics,
                limits,
                "leaf_children",
                page.offset + 4,
                Some(page.summary.page_id),
                "leaf pages cannot reference children",
            );
        }
        for entry in &page.entries {
            if let Some(child) = entry.child {
                if !ids.contains_key(&child) {
                    push_diag(
                        &mut diagnostics,
                        limits,
                        "missing_child",
                        entry.offset + 8,
                        Some(page.summary.page_id),
                        "child page id does not exist",
                    );
                }
            }
        }
    }
    for parent in &pages {
        if parent.summary.kind != "internal"
            || parent.summary.children.len() != parent.entries.len() + 1
        {
            continue;
        }
        for (i, entry) in parent.entries.iter().enumerate() {
            let left = ids
                .get(&parent.summary.children[i])
                .and_then(|idx| pages.get(*idx));
            let right = ids
                .get(&parent.summary.children[i + 1])
                .and_then(|idx| pages.get(*idx));
            if left.is_none() || right.is_none() {
                continue;
            }
            let left = left.unwrap();
            let right = right.unwrap();
            if left.summary.level + 1 != parent.summary.level
                || right.summary.level + 1 != parent.summary.level
            {
                push_diag(
                    &mut diagnostics,
                    limits,
                    "child_level",
                    entry.offset + 8,
                    Some(parent.summary.page_id),
                    "child level must be exactly one below parent",
                );
            }
            if left.entries.last().is_some_and(|e| e.key >= entry.key)
                || right.entries.first().is_some_and(|e| e.key < entry.key)
            {
                push_diag(
                    &mut diagnostics,
                    limits,
                    "separator_range",
                    entry.offset,
                    Some(parent.summary.page_id),
                    "separator key is inconsistent with adjacent child key ranges",
                );
            }
        }
    }
    Ok(Report {
        format_version: version,
        page_size,
        page_count,
        pages: pages.into_iter().map(|p| p.summary).collect(),
        diagnostics,
    })
}

fn push_diag(
    out: &mut Vec<Diagnostic>,
    limits: Limits,
    code: &str,
    offset: usize,
    page_id: Option<u32>,
    message: &str,
) {
    if out.len() < limits.max_diagnostics {
        out.push(Diagnostic {
            code: code.into(),
            offset,
            page_id,
            message: message.into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_truncated_and_reports_bad_slot_without_panicking() {
        assert!(inspect(b"BTPG", Limits::default()).is_err());
        let mut fixture = vec![0; 16 + 128];
        fixture[..4].copy_from_slice(MAGIC);
        fixture[4..6].copy_from_slice(&1u16.to_le_bytes());
        fixture[8..12].copy_from_slice(&128u32.to_le_bytes());
        fixture[12..16].copy_from_slice(&1u32.to_le_bytes());
        fixture[16 + 6..16 + 8].copy_from_slice(&1u16.to_le_bytes());
        fixture[16 + 24..16 + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        fixture[16 + 28..16 + 30].copy_from_slice(&12u16.to_le_bytes());
        let report = inspect(&fixture, Limits::default()).unwrap();
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "invalid_offset"));
    }
}
