use crate::input::CallSite;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize)]
pub struct HotspotKey {
    pub crate_name: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub macro_name: String,
}
impl From<&CallSite> for HotspotKey {
    fn from(s: &CallSite) -> Self {
        Self {
            crate_name: s.crate_name.clone(),
            file: s.file.clone(),
            line: s.line,
            column: s.column,
            macro_name: s.macro_name.clone(),
        }
    }
}
impl PartialEq for HotspotKey {
    fn eq(&self, o: &Self) -> bool {
        (
            &self.crate_name,
            &self.file,
            self.line,
            self.column,
            &self.macro_name,
        ) == (&o.crate_name, &o.file, o.line, o.column, &o.macro_name)
    }
}
impl Eq for HotspotKey {}
impl PartialOrd for HotspotKey {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for HotspotKey {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (
            &self.crate_name,
            &self.file,
            self.line,
            self.column,
            &self.macro_name,
        )
            .cmp(&(&o.crate_name, &o.file, o.line, o.column, &o.macro_name))
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct CrateTotal {
    pub call_sites: u64,
    pub measured_call_sites: u64,
    pub expanded_tokens: u64,
    pub expanded_bytes: u64,
    pub invocations: u64,
    pub max_nesting_depth: u32,
    pub measured_duration_ms: f64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Hotspot {
    pub key: HotspotKey,
    pub call_site_id: String,
    pub expanded_tokens: Option<u64>,
    pub expanded_bytes: Option<u64>,
    pub nesting_depth: Option<u32>,
    pub invocations: Option<u64>,
    pub measured_duration_ms: Option<f64>,
    pub cost_estimate: Option<f64>,
    pub data_status: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct AnalysisReport {
    pub schema_version: u32,
    pub crate_name: String,
    pub hotspots: Vec<Hotspot>,
    pub crate_totals: BTreeMap<String, CrateTotal>,
    pub diagnostics: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct HotspotChange {
    pub key: HotspotKey,
    pub change: String,
    pub expanded_bytes_delta: i128,
    pub invocations_delta: i128,
}
#[derive(Clone, Debug, Serialize)]
pub struct ComparisonReport {
    pub schema_version: u32,
    pub baseline_crate: String,
    pub candidate_crate: String,
    pub changes: Vec<HotspotChange>,
}
