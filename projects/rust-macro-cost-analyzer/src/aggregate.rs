use crate::input::{CallSite, CargoPackage, InputDocument, Provenance};
use crate::report::{
    AnalysisReport, CallSiteKey, CallSiteReport, ComparisonReport, CrateTotal, Diagnostic,
    ExpansionMetrics, MacroHotspot, MetricTotals,
};
use std::collections::{BTreeMap, HashMap};

#[derive(Default)]
struct TotalsAccumulator {
    call_sites: u64,
    sites_with_measured_data: u64,
    sites_with_estimated_data: u64,
    sites_without_expansion_data: u64,
    max_call_nesting_depth: u32,
    measured: MetricTotals,
    estimated: MetricTotals,
}

pub fn analyze(input: &InputDocument) -> AnalysisReport {
    let package_ids = package_crate_ids(input);
    let packages: HashMap<_, _> = input
        .cargo_metadata
        .packages
        .iter()
        .map(|package| (package.id.as_str(), package))
        .collect();
    let nesting_depths = call_nesting_depths(&input.call_sites);
    let stats_by_site: HashMap<_, _> = input
        .expansion_stats
        .iter()
        .map(|stat| ((stat.call_site_id.as_str(), stat.provenance), stat))
        .collect();

    let mut crate_totals: BTreeMap<String, (String, String, TotalsAccumulator)> = BTreeMap::new();
    let mut macro_totals: BTreeMap<(String, String), (String, String, TotalsAccumulator)> =
        BTreeMap::new();
    let mut call_sites = Vec::with_capacity(input.call_sites.len());
    let mut diagnostics = input
        .diagnostics
        .iter()
        .map(|message| Diagnostic {
            code: "input_diagnostic".into(),
            message: message.clone(),
            source_file: None,
            line: None,
            column: None,
        })
        .collect::<Vec<_>>();

    for package in &input.cargo_metadata.packages {
        crate_totals.insert(
            package_ids[package.id.as_str()].clone(),
            (
                package.name.clone(),
                package.version.clone(),
                TotalsAccumulator::default(),
            ),
        );
    }

    for unsupported in &input.unsupported {
        diagnostics.push(Diagnostic {
            code: unsupported.code.clone(),
            message: unsupported.message.clone(),
            source_file: unsupported.source_file.clone(),
            line: unsupported.line,
            column: unsupported.column,
        });
    }

    for site in &input.call_sites {
        let package = packages[site.package_id.as_str()];
        let crate_id = &package_ids[site.package_id.as_str()];
        let measured = stats_by_site
            .get(&(site.id.as_str(), Provenance::Measured))
            .map(|stat| ExpansionMetrics::from(*stat));
        let estimated = stats_by_site
            .get(&(site.id.as_str(), Provenance::Estimated))
            .map(|stat| ExpansionMetrics::from(*stat));
        let call_nesting_depth = nesting_depths[site.id.as_str()];
        let key = CallSiteKey {
            crate_id: crate_id.clone(),
            source_file: site.source_file.clone(),
            line: site.line,
            column: site.column,
            macro_path: site.macro_path.clone(),
            kind: site.kind.clone(),
        };
        let call_site_report = CallSiteReport {
            key: key.clone(),
            package_name: package.name.clone(),
            package_version: package.version.clone(),
            call_nesting_depth,
            measured: measured.clone(),
            estimated: estimated.clone(),
        };
        add_diagnostics(site, &call_site_report, &mut diagnostics);

        let crate_accumulator = crate_totals.entry(crate_id.clone()).or_insert_with(|| {
            (
                package.name.clone(),
                package.version.clone(),
                TotalsAccumulator::default(),
            )
        });
        add_site(
            &mut crate_accumulator.2,
            measured.as_ref(),
            estimated.as_ref(),
            call_nesting_depth,
        );
        let macro_accumulator = macro_totals
            .entry((crate_id.clone(), site.macro_path.clone()))
            .or_insert_with(|| {
                (
                    package.name.clone(),
                    package.version.clone(),
                    TotalsAccumulator::default(),
                )
            });
        add_site(
            &mut macro_accumulator.2,
            measured.as_ref(),
            estimated.as_ref(),
            call_nesting_depth,
        );
        call_sites.push(call_site_report);
    }

    call_sites.sort_by(|left, right| left.key.cmp(&right.key));
    diagnostics.sort();
    diagnostics.dedup();

    let mut crate_totals = crate_totals
        .into_iter()
        .map(
            |(crate_id, (crate_name, crate_version, totals))| CrateTotal {
                crate_id,
                crate_name,
                crate_version,
                call_sites: totals.call_sites,
                sites_with_measured_data: totals.sites_with_measured_data,
                sites_with_estimated_data: totals.sites_with_estimated_data,
                sites_without_expansion_data: totals.sites_without_expansion_data,
                max_call_nesting_depth: totals.max_call_nesting_depth,
                measured: totals.measured,
                estimated: totals.estimated,
            },
        )
        .collect::<Vec<_>>();
    crate_totals.sort_by(|left, right| left.crate_id.cmp(&right.crate_id));

    let mut macro_hotspots = macro_totals
        .into_iter()
        .map(
            |((crate_id, macro_path), (crate_name, crate_version, totals))| MacroHotspot {
                crate_id,
                crate_name,
                crate_version,
                macro_path,
                call_sites: totals.call_sites,
                sites_with_measured_data: totals.sites_with_measured_data,
                sites_with_estimated_data: totals.sites_with_estimated_data,
                sites_without_expansion_data: totals.sites_without_expansion_data,
                repeated: totals.call_sites > 1,
                measured: totals.measured,
                estimated: totals.estimated,
            },
        )
        .collect::<Vec<_>>();
    macro_hotspots.sort_by(|left, right| {
        right
            .measured
            .expanded_tokens
            .unwrap_or(0)
            .cmp(&left.measured.expanded_tokens.unwrap_or(0))
            .then_with(|| {
                right
                    .estimated
                    .expanded_tokens
                    .unwrap_or(0)
                    .cmp(&left.estimated.expanded_tokens.unwrap_or(0))
            })
            .then_with(|| left.crate_id.cmp(&right.crate_id))
            .then_with(|| left.macro_path.cmp(&right.macro_path))
    });

    AnalysisReport {
        schema_version: 1,
        package_count: input.cargo_metadata.packages.len() as u64,
        call_sites,
        crate_totals,
        macro_hotspots,
        diagnostics,
    }
}

fn add_site(
    totals: &mut TotalsAccumulator,
    measured: Option<&ExpansionMetrics>,
    estimated: Option<&ExpansionMetrics>,
    call_nesting_depth: u32,
) {
    totals.call_sites += 1;
    totals.max_call_nesting_depth = totals.max_call_nesting_depth.max(call_nesting_depth);
    if let Some(metrics) = measured {
        totals.sites_with_measured_data += 1;
        totals.measured.add(metrics);
    }
    if let Some(metrics) = estimated {
        totals.sites_with_estimated_data += 1;
        totals.estimated.add(metrics);
    }
    if measured.is_none() && estimated.is_none() {
        totals.sites_without_expansion_data += 1;
    }
}

fn add_diagnostics(site: &CallSite, report: &CallSiteReport, output: &mut Vec<Diagnostic>) {
    if report.measured.is_none() && report.estimated.is_none() {
        output.push(site_diagnostic(
            site,
            "missing_expansion_stats",
            "No compiler expansion statistics were supplied for this macro call site.",
        ));
    }
    if report
        .measured
        .as_ref()
        .and_then(|metrics| metrics.duration_us)
        .is_none()
    {
        output.push(site_diagnostic(
            site,
            "compile_time_unavailable",
            "No measured per-call-site compiler duration was supplied.",
        ));
    }
    if report.estimated.is_some() {
        output.push(site_diagnostic(
            site,
            "estimated_expansion_metrics",
            "Estimated expansion metrics are reported separately from measured metrics.",
        ));
    }
}

fn site_diagnostic(site: &CallSite, code: &str, message: &str) -> Diagnostic {
    Diagnostic {
        code: code.into(),
        message: message.into(),
        source_file: Some(site.source_file.clone()),
        line: Some(site.line),
        column: Some(site.column),
    }
}

fn package_crate_ids(input: &InputDocument) -> HashMap<&str, String> {
    let mut counts = HashMap::new();
    for package in &input.cargo_metadata.packages {
        *counts
            .entry((package.name.as_str(), package.version.as_str()))
            .or_insert(0_u32) += 1;
    }
    input
        .cargo_metadata
        .packages
        .iter()
        .map(|package| {
            let base = format!("{}@{}", package.name, package.version);
            let crate_id = if counts[&(package.name.as_str(), package.version.as_str())] > 1 {
                format!("{base}#{}", short_manifest_hash(package, input))
            } else {
                base
            };
            (package.id.as_str(), crate_id)
        })
        .collect()
}

fn short_manifest_hash(package: &CargoPackage, input: &InputDocument) -> String {
    let manifest = package.manifest_path.replace('\\', "/");
    let relative = input
        .cargo_metadata
        .workspace_root
        .as_deref()
        .map(|root| relative_path(root, &manifest))
        .unwrap_or_else(|| {
            manifest
                .rsplit('/')
                .take(2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("/")
        });
    let hash = relative.bytes().fold(0xcbf29ce484222325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

fn relative_path(root: &str, path: &str) -> String {
    let root_parts = normalized_components(root);
    let path_parts = normalized_components(path);
    let shared = root_parts
        .iter()
        .zip(&path_parts)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = vec![".."; root_parts.len().saturating_sub(shared)];
    relative.extend(path_parts[shared..].iter().copied());
    relative.join("/")
}

fn normalized_components(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect()
}

fn call_nesting_depths(sites: &[CallSite]) -> HashMap<&str, u32> {
    let by_id: HashMap<_, _> = sites.iter().map(|site| (site.id.as_str(), site)).collect();
    let mut depths = HashMap::with_capacity(sites.len());
    for site in sites {
        if depths.contains_key(site.id.as_str()) {
            continue;
        }
        let mut chain = Vec::new();
        let mut current = Some(site.id.as_str());
        let mut depth = 0;
        while let Some(id) = current {
            if let Some(known) = depths.get(id) {
                depth = *known;
                break;
            }
            chain.push(id);
            current = by_id[id].parent_call_site_id.as_deref();
        }
        for id in chain.into_iter().rev() {
            depth += 1;
            depths.insert(id, depth);
        }
    }
    depths
}

#[derive(Clone, Debug)]
pub struct MetricDelta {
    pub expanded_tokens: Option<i128>,
    pub expanded_nodes: Option<i128>,
    pub max_expansion_depth: Option<i128>,
    pub duration_us: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct CallSiteChange {
    pub key: CallSiteKey,
    pub change: String,
    pub baseline_status: Option<&'static str>,
    pub candidate_status: Option<&'static str>,
    pub measured_delta: MetricDelta,
    pub estimated_delta: MetricDelta,
    pub coverage_changes: Vec<String>,
}

impl CallSiteChange {
    pub fn to_json(&self) -> crate::json::JsonValue {
        use crate::json::JsonValue as J;
        J::object([
            (
                "baseline_status".into(),
                optional_status(self.baseline_status),
            ),
            (
                "candidate_status".into(),
                optional_status(self.candidate_status),
            ),
            ("change".into(), J::string(&self.change)),
            (
                "coverage_changes".into(),
                J::Array(self.coverage_changes.iter().map(J::string).collect()),
            ),
            ("crate_id".into(), J::string(&self.key.crate_id)),
            ("estimated_delta".into(), delta_json(&self.estimated_delta)),
            ("kind".into(), J::string(&self.key.kind)),
            ("line".into(), J::number(self.key.line)),
            ("column".into(), J::number(self.key.column)),
            ("macro_path".into(), J::string(&self.key.macro_path)),
            ("measured_delta".into(), delta_json(&self.measured_delta)),
            ("source_file".into(), J::string(&self.key.source_file)),
        ])
    }
}

fn optional_status(status: Option<&'static str>) -> crate::json::JsonValue {
    match status {
        Some(status) => crate::json::JsonValue::string(status),
        None => crate::json::JsonValue::Null,
    }
}

fn delta_json(delta: &MetricDelta) -> crate::json::JsonValue {
    use crate::json::JsonValue as J;
    J::object([
        ("duration_us".into(), J::optional_number(delta.duration_us)),
        (
            "expanded_nodes".into(),
            J::optional_number(delta.expanded_nodes),
        ),
        (
            "expanded_tokens".into(),
            J::optional_number(delta.expanded_tokens),
        ),
        (
            "max_expansion_depth".into(),
            J::optional_number(delta.max_expansion_depth),
        ),
    ])
}

pub fn compare(baseline: &AnalysisReport, candidate: &AnalysisReport) -> ComparisonReport {
    let before: BTreeMap<_, _> = baseline
        .call_sites
        .iter()
        .map(|site| (site.key.clone(), site))
        .collect();
    let after: BTreeMap<_, _> = candidate
        .call_sites
        .iter()
        .map(|site| (site.key.clone(), site))
        .collect();
    let mut changes = Vec::new();

    for (key, current) in &after {
        match before.get(key) {
            None => changes.push(CallSiteChange {
                key: key.clone(),
                change: "new".into(),
                baseline_status: None,
                candidate_status: Some(current.data_status()),
                measured_delta: empty_delta(),
                estimated_delta: empty_delta(),
                coverage_changes: Vec::new(),
            }),
            Some(previous) => {
                let measured_delta =
                    metric_delta(previous.measured.as_ref(), current.measured.as_ref());
                let estimated_delta =
                    metric_delta(previous.estimated.as_ref(), current.estimated.as_ref());
                let mut coverage_changes = Vec::new();
                add_coverage_changes(
                    "measured",
                    previous.measured.as_ref(),
                    current.measured.as_ref(),
                    &mut coverage_changes,
                );
                add_coverage_changes(
                    "estimated",
                    previous.estimated.as_ref(),
                    current.estimated.as_ref(),
                    &mut coverage_changes,
                );
                let status = delta_status(&measured_delta, &estimated_delta, &coverage_changes);
                if let Some(change) = status {
                    changes.push(CallSiteChange {
                        key: key.clone(),
                        change: change.into(),
                        baseline_status: Some(previous.data_status()),
                        candidate_status: Some(current.data_status()),
                        measured_delta,
                        estimated_delta,
                        coverage_changes,
                    });
                }
            }
        }
    }

    for (key, previous) in &before {
        if !after.contains_key(key) {
            changes.push(CallSiteChange {
                key: key.clone(),
                change: "removed".into(),
                baseline_status: Some(previous.data_status()),
                candidate_status: None,
                measured_delta: empty_delta(),
                estimated_delta: empty_delta(),
                coverage_changes: Vec::new(),
            });
        }
    }
    changes.sort_by(|left, right| left.key.cmp(&right.key));
    ComparisonReport {
        schema_version: 1,
        changes,
    }
}

fn empty_delta() -> MetricDelta {
    MetricDelta {
        expanded_tokens: None,
        expanded_nodes: None,
        max_expansion_depth: None,
        duration_us: None,
    }
}

fn metric_delta(
    before: Option<&ExpansionMetrics>,
    after: Option<&ExpansionMetrics>,
) -> MetricDelta {
    let (Some(before), Some(after)) = (before, after) else {
        return empty_delta();
    };
    MetricDelta {
        expanded_tokens: subtract(after.expanded_tokens, before.expanded_tokens),
        expanded_nodes: subtract(after.expanded_nodes, before.expanded_nodes),
        max_expansion_depth: subtract(after.max_expansion_depth, before.max_expansion_depth),
        duration_us: subtract_f64(after.duration_us, before.duration_us),
    }
}

fn subtract<T>(after: Option<T>, before: Option<T>) -> Option<i128>
where
    T: Into<i128>,
{
    Some(after?.into() - before?.into())
}

fn subtract_f64(after: Option<f64>, before: Option<f64>) -> Option<f64> {
    Some(after? - before?)
}

fn add_coverage_changes(
    provenance: &str,
    before: Option<&ExpansionMetrics>,
    after: Option<&ExpansionMetrics>,
    output: &mut Vec<String>,
) {
    let field_pairs = [
        (
            "expanded_tokens",
            before.and_then(|m| m.expanded_tokens).is_some(),
            after.and_then(|m| m.expanded_tokens).is_some(),
        ),
        (
            "expanded_nodes",
            before.and_then(|m| m.expanded_nodes).is_some(),
            after.and_then(|m| m.expanded_nodes).is_some(),
        ),
        (
            "max_expansion_depth",
            before.and_then(|m| m.max_expansion_depth).is_some(),
            after.and_then(|m| m.max_expansion_depth).is_some(),
        ),
        (
            "duration_us",
            before.and_then(|m| m.duration_us).is_some(),
            after.and_then(|m| m.duration_us).is_some(),
        ),
    ];
    for (field, was_available, is_available) in field_pairs {
        if was_available != is_available {
            let availability = if is_available {
                "available"
            } else {
                "unavailable"
            };
            output.push(format!("{provenance}.{field}.{availability}"));
        }
    }
}

fn delta_status(
    measured: &MetricDelta,
    estimated: &MetricDelta,
    coverage: &[String],
) -> Option<&'static str> {
    let deltas = [measured, estimated];
    let has_positive = deltas.iter().any(|delta| delta_has_positive(delta));
    let has_negative = deltas.iter().any(|delta| delta_has_negative(delta));
    if has_positive {
        Some("regressed")
    } else if has_negative {
        Some("improved")
    } else if coverage.iter().any(|change| change.ends_with(".available")) {
        Some("coverage_improved")
    } else if !coverage.is_empty() {
        Some("coverage_lost")
    } else {
        None
    }
}

fn delta_has_positive(delta: &MetricDelta) -> bool {
    delta.expanded_tokens.is_some_and(|value| value > 0)
        || delta.expanded_nodes.is_some_and(|value| value > 0)
        || delta.max_expansion_depth.is_some_and(|value| value > 0)
        || delta.duration_us.is_some_and(|value| value > 0.0)
}

fn delta_has_negative(delta: &MetricDelta) -> bool {
    delta.expanded_tokens.is_some_and(|value| value < 0)
        || delta.expanded_nodes.is_some_and(|value| value < 0)
        || delta.max_expansion_depth.is_some_and(|value| value < 0)
        || delta.duration_us.is_some_and(|value| value < 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::parse_document;

    #[test]
    fn aggregates_measured_and_estimated_metrics_and_keeps_missing_sites_visible() {
        let input = parse_document(include_bytes!("../fixtures/baseline.json")).unwrap();
        let report = analyze(&input);
        assert_eq!(report.call_sites.len(), 5);
        let crate_total = &report.crate_totals[0];
        assert_eq!(crate_total.call_sites, 5);
        assert_eq!(crate_total.measured.expanded_tokens, Some(220));
        assert_eq!(crate_total.estimated.expanded_tokens, Some(80));
        assert_eq!(crate_total.sites_without_expansion_data, 1);
        assert!(report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "expansion_artifact_unavailable"));
        assert!(report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "compile_time_unavailable"));
    }

    #[test]
    fn comparison_separates_regressions_new_sites_and_metric_coverage() {
        let before = analyze(&parse_document(include_bytes!("../fixtures/baseline.json")).unwrap());
        let after = analyze(&parse_document(include_bytes!("../fixtures/candidate.json")).unwrap());
        let changes = compare(&before, &after);
        let regressed = changes
            .changes
            .iter()
            .find(|change| change.change == "regressed" && change.key.macro_path == "Clone")
            .unwrap();
        assert_eq!(regressed.measured_delta.expanded_tokens, Some(40));
        assert_eq!(
            changes
                .changes
                .iter()
                .filter(|change| change.change == "new")
                .count(),
            1
        );
        assert!(regressed
            .coverage_changes
            .contains(&"measured.duration_us.available".into()));
    }

    #[test]
    fn repeated_macro_call_sites_are_aggregated_by_crate_and_path() {
        let input = parse_document(include_bytes!("../fixtures/baseline.json")).unwrap();
        let report = analyze(&input);
        let repeated = report
            .macro_hotspots
            .iter()
            .find(|hotspot| hotspot.macro_path == "demo_macros::repeat")
            .unwrap();
        assert_eq!(repeated.call_sites, 2);
        assert!(repeated.repeated);
    }
}
