#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct CallSiteKey {
    pub crate_id: String,
    pub source_file: String,
    pub line: u32,
    pub column: u32,
    pub macro_path: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default)]
pub struct ExpansionMetrics {
    pub expanded_tokens: Option<u64>,
    pub expanded_nodes: Option<u64>,
    pub max_expansion_depth: Option<u32>,
    pub duration_us: Option<f64>,
}

impl From<&crate::input::ExpansionStat> for ExpansionMetrics {
    fn from(stat: &crate::input::ExpansionStat) -> Self {
        Self {
            expanded_tokens: stat.expanded_tokens,
            expanded_nodes: stat.expanded_nodes,
            max_expansion_depth: stat.max_expansion_depth,
            duration_us: stat.duration_us,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CallSiteReport {
    pub key: CallSiteKey,
    pub package_name: String,
    pub package_version: String,
    pub call_nesting_depth: u32,
    pub measured: Option<ExpansionMetrics>,
    pub estimated: Option<ExpansionMetrics>,
}

#[derive(Clone, Debug, Default)]
pub struct MetricTotals {
    pub expanded_tokens: Option<u128>,
    pub expanded_nodes: Option<u128>,
    pub max_expansion_depth: Option<u32>,
    pub duration_us: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct CrateTotal {
    pub crate_id: String,
    pub crate_name: String,
    pub crate_version: String,
    pub call_sites: u64,
    pub sites_with_measured_data: u64,
    pub sites_with_estimated_data: u64,
    pub sites_without_expansion_data: u64,
    pub max_call_nesting_depth: u32,
    pub measured: MetricTotals,
    pub estimated: MetricTotals,
}

#[derive(Clone, Debug)]
pub struct MacroHotspot {
    pub crate_id: String,
    pub crate_name: String,
    pub crate_version: String,
    pub macro_path: String,
    pub call_sites: u64,
    pub sites_with_measured_data: u64,
    pub sites_with_estimated_data: u64,
    pub sites_without_expansion_data: u64,
    pub repeated: bool,
    pub measured: MetricTotals,
    pub estimated: MetricTotals,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub source_file: Option<String>,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct AnalysisReport {
    pub schema_version: u32,
    pub package_count: u64,
    pub call_sites: Vec<CallSiteReport>,
    pub crate_totals: Vec<CrateTotal>,
    pub macro_hotspots: Vec<MacroHotspot>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug)]
pub struct ComparisonReport {
    pub schema_version: u32,
    pub changes: Vec<crate::aggregate::CallSiteChange>,
}

impl AnalysisReport {
    pub fn to_json(&self) -> crate::json::JsonValue {
        use crate::json::JsonValue as J;

        J::object([
            (
                "call_sites".into(),
                J::Array(self.call_sites.iter().map(call_site_json).collect()),
            ),
            (
                "crate_totals".into(),
                J::Array(self.crate_totals.iter().map(crate_total_json).collect()),
            ),
            (
                "diagnostics".into(),
                J::Array(self.diagnostics.iter().map(diagnostic_json).collect()),
            ),
            (
                "macro_hotspots".into(),
                J::Array(self.macro_hotspots.iter().map(macro_hotspot_json).collect()),
            ),
            ("package_count".into(), J::number(self.package_count)),
            ("schema_version".into(), J::number(self.schema_version)),
        ])
    }
}

impl ComparisonReport {
    pub fn to_json(&self) -> crate::json::JsonValue {
        use crate::json::JsonValue as J;
        J::object([
            (
                "changes".into(),
                J::Array(
                    self.changes
                        .iter()
                        .map(crate::aggregate::CallSiteChange::to_json)
                        .collect(),
                ),
            ),
            ("schema_version".into(), J::number(self.schema_version)),
        ])
    }
}

fn call_site_json(site: &CallSiteReport) -> crate::json::JsonValue {
    use crate::json::JsonValue as J;
    J::object([
        (
            "call_nesting_depth".into(),
            J::number(site.call_nesting_depth),
        ),
        ("crate_id".into(), J::string(&site.key.crate_id)),
        ("crate_name".into(), J::string(&site.package_name)),
        ("crate_version".into(), J::string(&site.package_version)),
        ("estimated".into(), metrics_json(site.estimated.as_ref())),
        ("kind".into(), J::string(&site.key.kind)),
        ("line".into(), J::number(site.key.line)),
        ("column".into(), J::number(site.key.column)),
        ("macro_path".into(), J::string(&site.key.macro_path)),
        ("measured".into(), metrics_json(site.measured.as_ref())),
        ("source_file".into(), J::string(&site.key.source_file)),
        ("stable_key".into(), call_site_key_json(&site.key)),
        ("status".into(), J::string(site.data_status())),
    ])
}

fn call_site_key_json(key: &CallSiteKey) -> crate::json::JsonValue {
    use crate::json::JsonValue as J;
    J::object([
        ("column".into(), J::number(key.column)),
        ("crate_id".into(), J::string(&key.crate_id)),
        ("kind".into(), J::string(&key.kind)),
        ("line".into(), J::number(key.line)),
        ("macro_path".into(), J::string(&key.macro_path)),
        ("source_file".into(), J::string(&key.source_file)),
    ])
}

fn metrics_json(metrics: Option<&ExpansionMetrics>) -> crate::json::JsonValue {
    use crate::json::JsonValue as J;
    match metrics {
        Some(metrics) => J::object([
            (
                "duration_us".into(),
                J::optional_number(metrics.duration_us),
            ),
            (
                "expanded_nodes".into(),
                J::optional_number(metrics.expanded_nodes),
            ),
            (
                "expanded_tokens".into(),
                J::optional_number(metrics.expanded_tokens),
            ),
            (
                "max_expansion_depth".into(),
                J::optional_number(metrics.max_expansion_depth),
            ),
        ]),
        None => J::Null,
    }
}

fn metric_totals_json(metrics: &MetricTotals) -> crate::json::JsonValue {
    use crate::json::JsonValue as J;
    J::object([
        (
            "duration_us".into(),
            J::optional_number(metrics.duration_us),
        ),
        (
            "expanded_nodes".into(),
            J::optional_number(metrics.expanded_nodes),
        ),
        (
            "expanded_tokens".into(),
            J::optional_number(metrics.expanded_tokens),
        ),
        (
            "max_expansion_depth".into(),
            J::optional_number(metrics.max_expansion_depth),
        ),
    ])
}

fn crate_total_json(total: &CrateTotal) -> crate::json::JsonValue {
    use crate::json::JsonValue as J;
    J::object([
        ("call_sites".into(), J::number(total.call_sites)),
        ("crate_id".into(), J::string(&total.crate_id)),
        ("crate_name".into(), J::string(&total.crate_name)),
        ("crate_version".into(), J::string(&total.crate_version)),
        ("estimated".into(), metric_totals_json(&total.estimated)),
        (
            "max_call_nesting_depth".into(),
            J::number(total.max_call_nesting_depth),
        ),
        ("measured".into(), metric_totals_json(&total.measured)),
        (
            "sites_with_estimated_data".into(),
            J::number(total.sites_with_estimated_data),
        ),
        (
            "sites_with_measured_data".into(),
            J::number(total.sites_with_measured_data),
        ),
        (
            "sites_without_expansion_data".into(),
            J::number(total.sites_without_expansion_data),
        ),
    ])
}

fn macro_hotspot_json(hotspot: &MacroHotspot) -> crate::json::JsonValue {
    use crate::json::JsonValue as J;
    J::object([
        ("call_sites".into(), J::number(hotspot.call_sites)),
        ("crate_id".into(), J::string(&hotspot.crate_id)),
        ("crate_name".into(), J::string(&hotspot.crate_name)),
        ("crate_version".into(), J::string(&hotspot.crate_version)),
        ("estimated".into(), metric_totals_json(&hotspot.estimated)),
        ("macro_path".into(), J::string(&hotspot.macro_path)),
        ("measured".into(), metric_totals_json(&hotspot.measured)),
        ("repeated".into(), J::Bool(hotspot.repeated)),
        (
            "sites_with_estimated_data".into(),
            J::number(hotspot.sites_with_estimated_data),
        ),
        (
            "sites_with_measured_data".into(),
            J::number(hotspot.sites_with_measured_data),
        ),
        (
            "sites_without_expansion_data".into(),
            J::number(hotspot.sites_without_expansion_data),
        ),
    ])
}

fn diagnostic_json(diagnostic: &Diagnostic) -> crate::json::JsonValue {
    use crate::json::JsonValue as J;
    J::object([
        ("code".into(), J::string(&diagnostic.code)),
        ("column".into(), J::optional_number(diagnostic.column)),
        ("line".into(), J::optional_number(diagnostic.line)),
        ("message".into(), J::string(&diagnostic.message)),
        (
            "source_file".into(),
            optional_string(diagnostic.source_file.as_deref()),
        ),
    ])
}

fn optional_string(value: Option<&str>) -> crate::json::JsonValue {
    match value {
        Some(value) => crate::json::JsonValue::string(value),
        None => crate::json::JsonValue::Null,
    }
}

impl CallSiteReport {
    pub fn data_status(&self) -> &'static str {
        match (self.measured.is_some(), self.estimated.is_some()) {
            (false, false) => "missing",
            (true, false) => "measured",
            (false, true) => "estimated",
            (true, true) => "mixed",
        }
    }
}

impl MetricTotals {
    pub fn add(&mut self, metrics: &ExpansionMetrics) {
        add_u64(&mut self.expanded_tokens, metrics.expanded_tokens);
        add_u64(&mut self.expanded_nodes, metrics.expanded_nodes);
        self.max_expansion_depth =
            max_option(self.max_expansion_depth, metrics.max_expansion_depth);
        if let Some(duration_us) = metrics.duration_us {
            self.duration_us = Some(self.duration_us.unwrap_or(0.0) + duration_us);
        }
    }
}

fn add_u64(total: &mut Option<u128>, value: Option<u64>) {
    if let Some(value) = value {
        *total = Some(total.unwrap_or(0) + u128::from(value));
    }
}

fn max_option<T: Ord>(left: Option<T>, right: Option<T>) -> Option<T> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}
