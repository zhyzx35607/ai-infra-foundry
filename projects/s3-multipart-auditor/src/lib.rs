use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_parts: usize,
    pub max_metadata_bytes: usize,
    pub max_metadata_entries: usize,
    pub max_metadata_key_bytes: usize,
    pub max_metadata_value_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 4 * 1024 * 1024,
            max_parts: 10_000,
            max_metadata_bytes: 64 * 1024,
            max_metadata_entries: 256,
            max_metadata_key_bytes: 256,
            max_metadata_value_bytes: 4096,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    pub upload_id: String,
    pub declared_part_count: Option<usize>,
    pub declared_total_size: Option<u64>,
    pub parts: Vec<Part>,
    #[serde(default)]
    pub completion: Option<Completion>,
    #[serde(default)]
    pub metadata: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub number: u32,
    pub size: u64,
    pub etag: Option<String>,
    /// Optional caller-provided object identity, useful for detecting repeated payload records.
    #[serde(default)]
    pub identity: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    pub parts: Vec<CompletedPart>,
    pub recorded_at_sequence: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompletedPart {
    pub number: u32,
    pub etag: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: &'static str,
    pub parts: Vec<u32>,
    pub message: String,
    pub remediation: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub format_version: u32,
    pub upload_id: String,
    pub valid: bool,
    pub observed_part_count: usize,
    pub observed_total_size: u64,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn parse(input: &[u8], limits: &Limits) -> Result<Manifest, String> {
    if input.len() > limits.max_input_bytes {
        return Err("input exceeds configured byte limit".into());
    }
    let manifest: Manifest =
        serde_json::from_slice(input).map_err(|e| format!("manifest JSON: {e}"))?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(format!(
            "unsupported format_version {}; expected {FORMAT_VERSION}",
            manifest.format_version
        ));
    }
    if manifest.parts.len() > limits.max_parts {
        return Err("part count exceeds configured limit".into());
    }
    let metadata_bytes = manifest.metadata.iter().fold(0usize, |n, (k, v)| {
        n.saturating_add(k.len()).saturating_add(v.len())
    });
    if metadata_bytes > limits.max_metadata_bytes
        || manifest.metadata.len() > limits.max_metadata_entries
    {
        return Err("metadata exceeds configured limits".into());
    }
    if manifest.metadata.iter().any(|(k, v)| {
        k.len() > limits.max_metadata_key_bytes || v.len() > limits.max_metadata_value_bytes
    }) {
        return Err("metadata key or value exceeds configured limit".into());
    }
    Ok(manifest)
}

pub fn audit(manifest: &Manifest) -> Report {
    let mut diagnostics = Vec::new();
    let mut numbers = manifest.parts.iter().map(|p| p.number).collect::<Vec<_>>();
    numbers.sort_unstable();
    let expected_count = manifest
        .declared_part_count
        .unwrap_or(manifest.parts.len())
        .min(10_000);
    let expected = (1..=expected_count as u32).collect::<Vec<_>>();
    let seen: BTreeSet<u32> = numbers.iter().copied().collect();
    let missing = expected
        .iter()
        .copied()
        .filter(|n| !seen.contains(n))
        .collect::<Vec<_>>();
    let duplicate = numbers
        .windows(2)
        .filter_map(|w| (w[0] == w[1]).then_some(w[0]))
        .collect::<Vec<_>>();
    if !missing.is_empty() {
        diagnostics.push(diag(
            "missing_parts",
            "error",
            missing,
            "Part numbering has gaps".into(),
            "Re-upload every missing part number before completion.",
        ));
    }
    if !duplicate.is_empty() {
        diagnostics.push(diag(
            "duplicate_part_number",
            "error",
            duplicate,
            "Part numbers are duplicated".into(),
            "Keep exactly one current record for each part number.",
        ));
    }
    if numbers.iter().any(|n| *n == 0 || *n > 10_000) {
        diagnostics.push(diag(
            "part_number_out_of_range",
            "error",
            numbers
                .iter()
                .copied()
                .filter(|n| *n == 0 || *n > 10_000)
                .collect(),
            "Part numbers must be between 1 and 10000".into(),
            "Use S3 part numbers in the inclusive range 1..=10000.",
        ));
    }
    let mut ordered = manifest.parts.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|p| p.number);
    let final_part_number = manifest
        .declared_part_count
        .and_then(|count| u32::try_from(count).ok())
        .or_else(|| ordered.last().map(|p| p.number));
    if manifest
        .parts
        .iter()
        .map(|p| p.number)
        .ne(ordered.iter().map(|p| p.number))
    {
        diagnostics.push(diag(
            "parts_reordered",
            "warning",
            manifest.parts.iter().map(|p| p.number).collect(),
            "Manifest records are not ordered by part number".into(),
            "Sort manifest parts by ascending part number before completion.",
        ));
    }
    let mut total = 0u64;
    let mut total_overflow = false;
    let mut identities = std::collections::BTreeMap::<&str, u32>::new();
    for p in &manifest.parts {
        if let Some(sum) = total.checked_add(p.size) {
            total = sum;
        } else {
            total_overflow = true;
            total = u64::MAX;
        }
        if p.size == 0 || p.size > 5 * 1024 * 1024 * 1024 {
            diagnostics.push(diag(
                "part_size_out_of_bounds",
                "error",
                vec![p.number],
                "Part size must be greater than zero and no more than 5 GiB".into(),
                "Re-upload the part with a size in the supported range.",
            ));
        }
        if Some(p.number) != final_part_number && p.size < 5 * 1024 * 1024 {
            diagnostics.push(diag(
                "nonfinal_part_too_small",
                "error",
                vec![p.number],
                "Non-final part size must be at least 5 MiB".into(),
                "Re-upload the non-final part with at least 5 MiB of data.",
            ));
        }
        if p.etag.as_deref().is_none_or(str::is_empty) {
            diagnostics.push(diag(
                "missing_etag",
                "error",
                vec![p.number],
                "Part has no ETag".into(),
                "Record the ETag returned for the uploaded part.",
            ));
        }
        if let Some(id) = p.identity.as_deref() {
            if let Some(first) = identities.insert(id, p.number) {
                diagnostics.push(diag(
                    "duplicate_identity",
                    "error",
                    vec![first, p.number],
                    "Multiple parts share the same identity".into(),
                    "Verify part payload identities and replace accidental duplicate uploads.",
                ));
            }
        }
    }
    if total_overflow {
        diagnostics.push(diag(
            "total_size_overflow",
            "error",
            Vec::new(),
            "Observed part sizes overflow the supported total-size range".into(),
            "Verify the recorded sizes and keep the aggregate within the unsigned 64-bit range.",
        ));
    }
    if let Some(count) = manifest.declared_part_count {
        if count != manifest.parts.len() {
            diagnostics.push(diag(
                "declared_count_mismatch",
                "error",
                Vec::new(),
                format!(
                    "Declared {count} parts but observed {}",
                    manifest.parts.len()
                ),
                "Regenerate the declared part count from the complete manifest.",
            ));
        }
    }
    if let Some(size) = manifest.declared_total_size {
        if size != total {
            diagnostics.push(diag(
                "declared_total_mismatch",
                "error",
                Vec::new(),
                format!("Declared total size {size} but observed {total}"),
                "Recompute the declared total from the recorded part sizes.",
            ));
        }
    }
    if let Some(completion) = &manifest.completion {
        let completed = completion
            .parts
            .iter()
            .map(|p| p.number)
            .collect::<Vec<_>>();
        if completed.windows(2).any(|w| w[0] >= w[1]) {
            diagnostics.push(diag(
                "completion_order",
                "error",
                completed.clone(),
                "Completion records must be strictly increasing by part number".into(),
                "Submit completion parts in ascending, unique part-number order.",
            ));
        }
        let expected = ordered.iter().map(|p| p.number).collect::<Vec<_>>();
        if completed != expected {
            diagnostics.push(diag(
                "completion_manifest_mismatch",
                "error",
                completed,
                "Completion records do not match manifest part numbers".into(),
                "Reconcile completion records with the manifest before finalizing.",
            ));
        }
        for cp in &completion.parts {
            if let Some(part) = manifest.parts.iter().find(|p| p.number == cp.number) {
                if part.etag.as_deref() != Some(cp.etag.as_str()) {
                    diagnostics.push(diag(
                        "completion_etag_mismatch",
                        "error",
                        vec![cp.number],
                        "Completion ETag does not match manifest ETag".into(),
                        "Use the exact ETag recorded for the uploaded part.",
                    ));
                }
            }
        }
    }
    diagnostics.sort_by(|a, b| {
        a.parts
            .first()
            .cmp(&b.parts.first())
            .then_with(|| a.code.cmp(b.code))
            .then_with(|| a.parts.cmp(&b.parts))
    });
    Report {
        format_version: FORMAT_VERSION,
        upload_id: manifest.upload_id.clone(),
        valid: diagnostics.iter().all(|d| d.severity != "error"),
        observed_part_count: manifest.parts.len(),
        observed_total_size: total,
        diagnostics,
    }
}

fn diag(
    code: &'static str,
    severity: &'static str,
    parts: Vec<u32>,
    message: String,
    remediation: &'static str,
) -> Diagnostic {
    Diagnostic {
        code,
        severity,
        parts,
        message,
        remediation,
    }
}

pub fn synthetic(kind: &str) -> Result<Manifest, String> {
    let mut m = Manifest {
        format_version: FORMAT_VERSION,
        upload_id: "synthetic-upload".into(),
        declared_part_count: Some(3),
        declared_total_size: Some(15 * 1024 * 1024),
        parts: (1..=3)
            .map(|n| Part {
                number: n,
                size: 5 * 1024 * 1024,
                etag: Some(format!("etag-{n}")),
                identity: Some(format!("payload-{n}")),
            })
            .collect(),
        completion: Some(Completion {
            parts: (1..=3)
                .map(|n| CompletedPart {
                    number: n,
                    etag: format!("etag-{n}"),
                })
                .collect(),
            recorded_at_sequence: Some(3),
        }),
        metadata: Default::default(),
    };
    match kind {
        "valid" => {},
        "incomplete" => { m.parts.pop(); m.completion.as_mut().unwrap().parts.pop(); m.declared_part_count = Some(3); },
        "duplicated" => { m.parts[1].number = 1; m.parts[1].identity = m.parts[0].identity.clone(); },
        "oversized" => { m.parts[0].size = 6 * 1024 * 1024 * 1024; },
        "inconsistent-total" => { m.declared_total_size = Some(99); },
        "reordered" => { m.parts.swap(0, 2); },
        _ => return Err("unknown synthetic state (valid, incomplete, duplicated, oversized, inconsistent-total, reordered)".into()),
    }
    Ok(m)
}
