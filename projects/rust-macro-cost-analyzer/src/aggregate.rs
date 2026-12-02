use crate::input::InputDocument;
use crate::report::{AnalysisReport, CrateTotal, Hotspot, HotspotKey};
use std::collections::BTreeMap;

pub fn analyze(input: &InputDocument) -> AnalysisReport {
    let stats: BTreeMap<_, _> = input
        .expansion_stats
        .iter()
        .map(|stat| (stat.call_site_id.as_str(), stat))
        .collect();
    let mut totals: BTreeMap<String, CrateTotal> = BTreeMap::new();
    let mut hotspots = Vec::new();
    let mut diagnostics = input.diagnostics.clone();

    for site in &input.call_sites {
        let total = totals.entry(site.crate_name.clone()).or_default();
        total.call_sites += 1;
        match stats.get(site.id.as_str()) {
            Some(stat) => {
                total.measured_call_sites += 1;
                total.expanded_tokens += stat.expanded_tokens.unwrap_or(0);
                total.expanded_bytes += stat.expanded_bytes.unwrap_or(0);
                total.invocations += stat.invocations.unwrap_or(0);
                total.max_nesting_depth =
                    total.max_nesting_depth.max(stat.nesting_depth.unwrap_or(0));
                if let Some(ms) = stat.duration_ms {
                    total.measured_duration_ms += ms;
                }
                hotspots.push(Hotspot {
                    key: HotspotKey::from(site),
                    call_site_id: site.id.clone(),
                    expanded_tokens: stat.expanded_tokens,
                    expanded_bytes: stat.expanded_bytes,
                    nesting_depth: stat.nesting_depth,
                    invocations: stat.invocations,
                    measured_duration_ms: stat.duration_ms,
                    cost_estimate: estimate_cost(
                        stat.expanded_tokens.unwrap_or(0),
                        stat.expanded_bytes.unwrap_or(0),
                    ),
                    data_status: if stat.expanded_tokens.is_some() && stat.expanded_bytes.is_some()
                    {
                        "measured".into()
                    } else if stat.expanded_tokens.is_some()
                        || stat.expanded_bytes.is_some()
                        || stat.nesting_depth.is_some()
                        || stat.invocations.is_some()
                        || stat.duration_ms.is_some()
                    {
                        "partial".into()
                    } else {
                        "missing".into()
                    },
                });
            }
            None => {
                diagnostics.push(format!(
                    "missing expansion statistics for call site {} ({}:{}:{})",
                    site.id, site.file, site.line, site.column
                ));
                hotspots.push(Hotspot {
                    key: HotspotKey::from(site),
                    call_site_id: site.id.clone(),
                    expanded_tokens: None,
                    expanded_bytes: None,
                    nesting_depth: None,
                    invocations: None,
                    measured_duration_ms: None,
                    cost_estimate: None,
                    data_status: "missing".into(),
                });
            }
        }
    }
    hotspots.sort_by(|a, b| {
        b.expanded_bytes
            .unwrap_or(0)
            .cmp(&a.expanded_bytes.unwrap_or(0))
            .then_with(|| b.invocations.unwrap_or(0).cmp(&a.invocations.unwrap_or(0)))
            .then_with(|| a.key.cmp(&b.key))
    });
    diagnostics.sort();
    diagnostics.dedup();
    AnalysisReport {
        schema_version: 1,
        crate_name: input.crate_name.clone(),
        hotspots,
        crate_totals: totals,
        diagnostics,
    }
}

fn estimate_cost(tokens: u64, bytes: u64) -> Option<f64> {
    // A size-based proxy is deliberately labeled as an estimate; it is not compiler wall time.
    (tokens > 0 || bytes > 0).then(|| (tokens as f64) + (bytes as f64 / 4.0))
}

pub fn compare(
    baseline: &AnalysisReport,
    candidate: &AnalysisReport,
) -> crate::report::ComparisonReport {
    let before: BTreeMap<_, _> = baseline
        .hotspots
        .iter()
        .map(|h| (h.key.clone(), h))
        .collect();
    let after: BTreeMap<_, _> = candidate
        .hotspots
        .iter()
        .map(|h| (h.key.clone(), h))
        .collect();
    let mut changes = Vec::new();
    for (key, current) in &after {
        if current.data_status == "missing" {
            continue;
        }
        match before.get(key) {
            None => changes.push(crate::report::HotspotChange {
                key: key.clone(),
                change: "new".into(),
                expanded_bytes_delta: current.expanded_bytes.unwrap_or(0) as i128,
                invocations_delta: current.invocations.unwrap_or(0) as i128,
            }),
            Some(previous) if previous.data_status == "missing" => {
                changes.push(crate::report::HotspotChange {
                    key: key.clone(),
                    change: "new".into(),
                    expanded_bytes_delta: current.expanded_bytes.unwrap_or(0) as i128,
                    invocations_delta: current.invocations.unwrap_or(0) as i128,
                })
            }
            Some(previous) => {
                let byte_delta = current.expanded_bytes.unwrap_or(0) as i128
                    - previous.expanded_bytes.unwrap_or(0) as i128;
                let invocation_delta = current.invocations.unwrap_or(0) as i128
                    - previous.invocations.unwrap_or(0) as i128;
                if byte_delta > 0 || invocation_delta > 0 {
                    changes.push(crate::report::HotspotChange {
                        key: key.clone(),
                        change: "regressed".into(),
                        expanded_bytes_delta: byte_delta,
                        invocations_delta: invocation_delta,
                    });
                }
            }
        }
    }
    changes.sort_by(|a, b| {
        b.expanded_bytes_delta
            .cmp(&a.expanded_bytes_delta)
            .then_with(|| a.key.cmp(&b.key))
    });
    crate::report::ComparisonReport {
        schema_version: 1,
        baseline_crate: baseline.crate_name.clone(),
        candidate_crate: candidate.crate_name.clone(),
        changes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::parse_document;

    #[test]
    fn aggregates_missing_metrics_and_reports_new_and_growing_hotspots() {
        let before = parse_document(br#"{"schema_version":1,"crate_name":"x","call_sites":[{"id":"a","crate_name":"x","macro_name":"m!","file":"src/lib.rs","line":1,"column":1},{"id":"b","crate_name":"x","macro_name":"n!","file":"src/lib.rs","line":2,"column":1}],"expansion_stats":[{"call_site_id":"a","expanded_bytes":10}]}"#).unwrap();
        let after = parse_document(br#"{"schema_version":1,"crate_name":"x","call_sites":[{"id":"a","crate_name":"x","macro_name":"m!","file":"src/lib.rs","line":1,"column":1},{"id":"b","crate_name":"x","macro_name":"n!","file":"src/lib.rs","line":2,"column":1}],"expansion_stats":[{"call_site_id":"a","expanded_bytes":20},{"call_site_id":"b","expanded_bytes":30,"invocations":4}]}"#).unwrap();
        let old_report = analyze(&before);
        assert_eq!(old_report.crate_totals["x"].expanded_bytes, 10);
        assert_eq!(
            old_report
                .hotspots
                .iter()
                .find(|h| h.call_site_id == "b")
                .unwrap()
                .expanded_bytes,
            None
        );
        let delta = compare(&old_report, &analyze(&after));
        assert_eq!(delta.changes.len(), 2);
        assert_eq!(delta.changes[0].change, "new");
        assert_eq!(delta.changes[1].expanded_bytes_delta, 10);
    }
}
