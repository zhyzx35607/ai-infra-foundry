use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Component, Path};

pub const DEFAULT_MAX_INPUT: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    pub path: Option<String>,
    pub line: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub file: String,
    pub file_id: String,
    pub start_line: u64,
    pub start_column: u64,
    pub end_line: u64,
    pub end_column: u64,
    pub count: u64,
    pub status: String,
    pub macro_expansion: bool,
    pub generated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSummary {
    pub path: String,
    pub file_id: String,
    pub lines: u64,
    pub covered_lines: u64,
    pub uncovered_lines: u64,
    pub skipped_lines: u64,
    pub unmapped_lines: u64,
    pub regions: usize,
    pub covered_regions: usize,
    pub uncovered_regions: usize,
    pub skipped_regions: usize,
    pub unmapped_regions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub files: Vec<FileSummary>,
    pub regions: Vec<Region>,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn normalize_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut parts = Vec::new();
    let absolute = replaced.starts_with('/');
    for component in Path::new(&replaced).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_some_and(|part: &&str| *part != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            Component::Normal(value) => parts.push(value.to_str().unwrap_or("")),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    let joined = parts.join("/");
    if absolute { format!("/{joined}") } else { joined }
}

fn file_id(path: &str) -> String {
    // Stable FNV-1a over normalized UTF-8 bytes, independent of randomized hash seeds.
    let hash = path.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

fn number(value: &Value) -> u64 { value.as_u64().unwrap_or(0) }
fn field_string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}
fn generated_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    segments.iter().any(|segment| matches!(*segment, "out" | "build" | "generated"))
        || lower.contains("<built-in>")
}

pub fn parse_export<R: Read>(mut reader: R, max_bytes: usize) -> Result<Value, Diagnostic> {
    let mut bytes = Vec::new();
    let mut limited = reader.by_ref().take(max_bytes.saturating_add(1) as u64);
    limited.read_to_end(&mut bytes).map_err(|error| Diagnostic {
        code: "input_read_error".into(), message: error.to_string(), path: None, line: None,
    })?;
    if bytes.len() > max_bytes {
        return Err(Diagnostic { code: "input_limit".into(), message: format!("input exceeds {max_bytes} byte limit"), path: None, line: None });
    }
    serde_json::from_slice(&bytes).map_err(|error| Diagnostic {
        code: "invalid_json".into(), message: error.to_string(), path: None, line: Some(error.line() as u64),
    })
}

#[derive(Default)]
struct SourceFile { lines: Vec<bool> }

pub fn map_export(export: &Value, sources: &BTreeMap<String, String>) -> Report {
    let mut indexed = BTreeMap::<String, SourceFile>::new();
    for (path, source) in sources {
        let normalized = normalize_path(path);
        let lines = source.lines().map(|line| !line.trim().is_empty()).collect();
        indexed.insert(normalized, SourceFile { lines });
    }
    let mut regions = Vec::new();
    let mut diagnostics = Vec::new();
    let data = export.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    if data.is_empty() {
        diagnostics.push(Diagnostic { code: "missing_data".into(), message: "LLVM export has no data records".into(), path: None, line: None });
    }
    for unit in data {
        let Some(files) = unit.get("files").and_then(Value::as_array) else {
            diagnostics.push(Diagnostic { code: "missing_files".into(), message: "coverage unit has no files array".into(), path: None, line: None });
            continue;
        };
        for file in files {
            let raw_path = field_string(file, "filename").unwrap_or_else(|| "<unknown>".into());
            let path = normalize_path(&raw_path);
            let id = file_id(&path);
            let generated = generated_path(&path);
            let macro_expansion = file.get("expansions").and_then(Value::as_array).is_some_and(|expansions| !expansions.is_empty());
            if file.get("filename").and_then(Value::as_str).is_none() {
                diagnostics.push(Diagnostic { code: "missing_filename".into(), message: "file record has no filename".into(), path: Some(path.clone()), line: None });
            }
            let records = file.get("regions").and_then(Value::as_array).cloned().unwrap_or_default();
            for record in records {
                let Some(tuple) = record.as_array() else {
                    diagnostics.push(Diagnostic { code: "invalid_region".into(), message: "region must be an array".into(), path: Some(path.clone()), line: None });
                    continue;
                };
                // llvm-cov regions are [start line, start column, end line,
                // end column, execution count, file id, expanded file id,
                // region kind]. The final fields vary by export version; the
                // first five are required and must be unsigned integers.
                if tuple.len() < 5 || tuple[..5].iter().any(|field| field.as_u64().is_none()) {
                    diagnostics.push(Diagnostic { code: "invalid_region".into(), message: "region requires five unsigned numeric fields".into(), path: Some(path.clone()), line: None });
                    continue;
                }
                let start_line = number(&tuple[0]);
                let start_column = number(&tuple[1]);
                let end_line = number(&tuple[2]);
                let end_column = number(&tuple[3]);
                let count = number(&tuple[4]);
                let skipped = tuple.get(5).and_then(Value::as_bool).unwrap_or(false);
                let status = if skipped { "skipped" } else if !indexed.contains_key(&path) || start_line == 0 { "unmapped" } else if count > 0 { "covered" } else { "uncovered" };
                if status == "unmapped" {
                    diagnostics.push(Diagnostic { code: "unmapped_region".into(), message: "coverage region has no corresponding source line".into(), path: Some(path.clone()), line: Some(start_line) });
                } else if !skipped && indexed.get(&path).is_some_and(|source| start_line as usize > source.lines.len()) {
                    diagnostics.push(Diagnostic { code: "line_out_of_range".into(), message: "region start line exceeds source length".into(), path: Some(path.clone()), line: Some(start_line) });
                }
                regions.push(Region { file: path.clone(), file_id: id.clone(), start_line, start_column, end_line, end_column, count, status: status.into(), macro_expansion, generated });
            }
        }
    }
    regions.sort_by(|a, b| (&a.file, a.start_line, a.start_column, a.end_line, a.end_column, &a.status, a.count).cmp(&(&b.file, b.start_line, b.start_column, b.end_line, b.end_column, &b.status, b.count)));
    let mut summaries = Vec::new();
    for (path, source) in indexed {
        let id = file_id(&path);
        let mut summary = FileSummary { path: path.clone(), file_id: id, lines: source.lines.len() as u64, covered_lines: 0, uncovered_lines: 0, skipped_lines: 0, unmapped_lines: 0, regions: 0, covered_regions: 0, uncovered_regions: 0, skipped_regions: 0, unmapped_regions: 0 };
        let mut line_states = BTreeMap::<u64, &str>::new();
        for region in regions.iter().filter(|region| region.file == path) {
            summary.regions += 1;
            match region.status.as_str() { "covered" => summary.covered_regions += 1, "uncovered" => summary.uncovered_regions += 1, "skipped" => summary.skipped_regions += 1, _ => summary.unmapped_regions += 1 }
            if region.status != "unmapped" && region.start_line > 0 && region.start_line <= summary.lines {
                let state = line_states.entry(region.start_line).or_insert(&region.status);
                if region.status == "covered" || (*state != "covered" && (region.status == "uncovered" || region.status == "skipped")) { *state = &region.status; }
            }
        }
        for (_line, state) in line_states {
            match state { "covered" => summary.covered_lines += 1, "uncovered" => summary.uncovered_lines += 1, "skipped" => summary.skipped_lines += 1, _ => summary.unmapped_lines += 1 }
        }
        summaries.push(summary);
    }
    Report { files: summaries, regions, diagnostics }
}

fn json_escape(text: &str) -> String { serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into()) }
impl Report {
    pub fn write_json<W: Write>(&self, mut out: W) -> std::io::Result<()> {
        write!(out, "{{\"files\":[")?;
        for (index, file) in self.files.iter().enumerate() {
            if index > 0 { write!(out, ",")?; }
            write!(out, "{{\"path\":{},\"file_id\":{},\"lines\":{},\"covered_lines\":{},\"uncovered_lines\":{},\"skipped_lines\":{},\"unmapped_lines\":{},\"regions\":{},\"covered_regions\":{},\"uncovered_regions\":{},\"skipped_regions\":{},\"unmapped_regions\":{}}}", json_escape(&file.path), json_escape(&file.file_id), file.lines, file.covered_lines, file.uncovered_lines, file.skipped_lines, file.unmapped_lines, file.regions, file.covered_regions, file.uncovered_regions, file.skipped_regions, file.unmapped_regions)?;
        }
        write!(out, "],\"regions\":[")?;
        for (index, region) in self.regions.iter().enumerate() {
            if index > 0 { write!(out, ",")?; }
            write!(out, "{{\"file\":{},\"file_id\":{},\"start_line\":{},\"start_column\":{},\"end_line\":{},\"end_column\":{},\"count\":{},\"status\":{},\"macro_expansion\":{},\"generated\":{}}}", json_escape(&region.file), json_escape(&region.file_id), region.start_line, region.start_column, region.end_line, region.end_column, region.count, json_escape(&region.status), region.macro_expansion, region.generated)?;
        }
        write!(out, "],\"diagnostics\":[")?;
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index > 0 { write!(out, ",")?; }
            write!(out, "{{\"code\":{},\"message\":{},\"path\":{},\"line\":{}}}", json_escape(&diagnostic.code), json_escape(&diagnostic.message), diagnostic.path.as_ref().map_or("null".into(), |value| json_escape(value)), diagnostic.line.map_or("null".into(), |value| value.to_string()))?;
        }
        writeln!(out, "]}}")
    }
}
