use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Read,
    path::Path,
};
use zip::ZipArchive;

#[derive(Clone, Debug)]
pub struct Limits {
    pub entries: usize,
    pub compressed_bytes: u64,
    pub uncompressed_bytes: u64,
    pub member_bytes: u64,
    pub max_compression_ratio: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            entries: 10_000,
            compressed_bytes: 512 << 20,
            uncompressed_bytes: 1 << 30,
            member_bytes: 256 << 20,
            max_compression_ratio: 200,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub severity: &'static str,
    pub code: &'static str,
    pub path: Option<String>,
    pub message: String,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub wheel: String,
    pub valid: bool,
    pub findings: Vec<Finding>,
    pub normalized_name: Option<String>,
    pub normalized_version: Option<String>,
    pub tags: Vec<String>,
    pub dependencies: Vec<String>,
    pub compatible: Option<bool>,
    pub compatibility: Vec<String>,
    pub top_level_modules: Vec<String>,
    pub entry_points: Vec<String>,
}
impl Report {
    fn add(
        &mut self,
        severity: &'static str,
        code: &'static str,
        path: Option<String>,
        message: impl Into<String>,
    ) {
        self.findings.push(Finding {
            severity,
            code,
            path,
            message: message.into(),
        });
    }
    fn finish(&mut self) {
        self.findings.sort_by(|a, b| {
            (&a.severity, &a.code, &a.path, &a.message).cmp(&(
                &b.severity,
                &b.code,
                &b.path,
                &b.message,
            ))
        });
        self.valid = !self.findings.iter().any(|f| f.severity == "error");
    }
}

#[derive(Default)]
struct Member {
    data: Vec<u8>,
    size: u64,
    sha256: String,
}

pub fn audit_path(path: impl AsRef<Path>, limits: &Limits) -> Result<Report, String> {
    let path = path.as_ref();
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    let mut report = Report {
        wheel: name.clone(),
        valid: false,
        findings: vec![],
        normalized_name: None,
        normalized_version: None,
        tags: vec![],
        dependencies: vec![],
        compatible: None,
        compatibility: vec![],
        top_level_modules: vec![],
        entry_points: vec![],
    };
    validate_filename(&name, &mut report);
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let archive_len = file.metadata().map_err(|e| e.to_string())?.len();
    if archive_len > limits.compressed_bytes {
        report.add(
            "error",
            "compressed_limit",
            None,
            "archive compressed size limit exceeded",
        );
        report.finish();
        return Ok(report);
    }
    let mut zip = ZipArchive::new(file).map_err(|e| format!("invalid ZIP archive: {e}"))?;
    if zip.len() > limits.entries {
        report.add(
            "error",
            "entry_limit",
            None,
            format!("{} entries exceeds limit {}", zip.len(), limits.entries),
        );
        report.finish();
        return Ok(report);
    }
    let mut members = BTreeMap::<String, Member>::new();
    let mut names = HashSet::new();
    let mut total = 0u64;
    let mut compressed = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("cannot read ZIP entry: {e}"))?;
        let member_name = entry.name().to_owned();
        compressed = compressed.saturating_add(entry.compressed_size());
        if entry.compressed_size() == 0 && entry.size() > 0
            || entry.compressed_size() > 0
                && entry.size()
                    > entry
                        .compressed_size()
                        .saturating_mul(limits.max_compression_ratio)
        {
            report.add(
                "error",
                "compression_ratio",
                Some(member_name.clone()),
                "member exceeds compression ratio limit",
            );
        }
        if compressed > limits.compressed_bytes {
            report.add(
                "error",
                "compressed_limit",
                None,
                "archive compressed size limit exceeded",
            );
            report.finish();
            return Ok(report);
        }
        if !names.insert(member_name.clone()) {
            report.add(
                "error",
                "duplicate_member",
                Some(member_name.clone()),
                "duplicate ZIP member",
            );
        }
        let normalized = member_name.replace('\\', "/");
        if normalized.starts_with('/')
            || normalized.split('/').any(|p| p == "..")
            || normalized.as_bytes().get(1) == Some(&b':')
        {
            report.add(
                "error",
                "unsafe_path",
                Some(member_name.clone()),
                "member path is absolute or traverses its parent",
            );
        }
        if normalized.starts_with(".data/scripts/")
            || normalized.contains(".data/scripts/")
            || normalized.starts_with("scripts/")
        {
            report.add(
                "warning",
                "script_member",
                Some(member_name.clone()),
                "wheel contains an executable script member; review before installation",
            );
        }
        let mut data = Vec::new();
        let mut hasher = Sha256::new();
        let mut size = 0u64;
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = entry
                .read(&mut buf)
                .map_err(|e| format!("member decompression failed for {member_name}: {e}"))?;
            if n == 0 {
                break;
            }
            size = size.saturating_add(n as u64);
            total = total.saturating_add(n as u64);
            if size > limits.member_bytes || total > limits.uncompressed_bytes {
                report.add(
                    "error",
                    "uncompressed_limit",
                    Some(member_name),
                    "decompressed data limit exceeded",
                );
                report.finish();
                return Ok(report);
            }
            hasher.update(&buf[..n]);
            if member_name.ends_with(".dist-info/entry_points.txt")
                || member_name.ends_with(".dist-info/RECORD")
                || member_name.ends_with(".dist-info/METADATA")
                || member_name.ends_with(".dist-info/WHEEL")
            {
                data.extend_from_slice(&buf[..n]);
            }
        }
        members.insert(
            member_name,
            Member {
                data,
                size,
                sha256: URL_SAFE_NO_PAD.encode(hasher.finalize()),
            },
        );
    }
    validate_metadata(&members, &mut report);
    validate_record(&members, &mut report);
    populate_metadata(&members, &mut report);
    inventory_surface(&members, &mut report);
    validate_filename_metadata(&name, &members, &mut report);
    report.finish();
    Ok(report)
}

fn inventory_surface(members: &BTreeMap<String, Member>, report: &mut Report) {
    let mut modules = HashSet::new();
    for (path, member) in members {
        if !path.starts_with("scripts/")
            && !path.contains(".data/")
            && (path.ends_with(".py") || path.ends_with(".so") || path.ends_with(".pyd"))
        {
            if let Some(top) = path.split('/').next() {
                let module = top
                    .trim_end_matches(".py")
                    .trim_end_matches(".so")
                    .trim_end_matches(".pyd");
                if !module.ends_with(".dist-info")
                    && !module.ends_with(".data")
                    && !module.is_empty()
                {
                    modules.insert(module.to_owned());
                }
            }
        }
        if path.ends_with(".dist-info/entry_points.txt") {
            let text = String::from_utf8_lossy(&member.data);
            for (line_no, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.starts_with('[') && line.ends_with(']') {
                    continue;
                }
                if !line.is_empty() && !line.starts_with('#') {
                    if let Some((key, value)) = line.split_once('=') {
                        let declaration = format!("{}={}", key.trim(), value.trim());
                        report.entry_points.push(declaration);
                        if value.contains('/') || value.contains('\\') || value.contains("..") {
                            report.add(
                                "error",
                                "entry_point_target",
                                Some(path.clone()),
                                format!("suspicious entry point target at line {}", line_no + 1),
                            );
                        }
                    } else {
                        report.add(
                            "error",
                            "entry_point_syntax",
                            Some(path.clone()),
                            format!("invalid entry point at line {}", line_no + 1),
                        );
                    }
                }
            }
        }
    }
    report.top_level_modules = modules.into_iter().collect();
    report.entry_points.sort();
}

fn validate_filename_metadata(
    filename: &str,
    members: &BTreeMap<String, Member>,
    report: &mut Report,
) {
    let stem = filename.strip_suffix(".whl").unwrap_or("");
    let parts: Vec<_> = stem.split('-').collect();
    if parts.len() < 5 {
        return;
    }
    let tag = parts[parts.len() - 3..].join("-");
    if let Some((_, wheel)) = members
        .iter()
        .find(|(p, _)| p.ends_with(".dist-info/WHEEL"))
    {
        let headers = parse_headers(&String::from_utf8_lossy(&wheel.data));
        let wheel_tags = headers.get("tag").cloned().unwrap_or_default();
        let expanded: HashSet<String> = wheel_tags
            .iter()
            .flat_map(|t| {
                let f: Vec<_> = t.split('-').collect();
                if f.len() != 3 {
                    return vec![t.clone()];
                }
                let mut out = Vec::new();
                for p in f[0].split('.') {
                    for a in f[1].split('.') {
                        for pl in f[2].split('.') {
                            out.push(format!("{p}-{a}-{pl}"));
                        }
                    }
                }
                out
            })
            .collect();
        let fname_expanded: HashSet<String> = {
            let f: Vec<_> = tag.split('-').collect();
            let mut out = HashSet::new();
            if f.len() == 3 {
                for p in f[0].split('.') {
                    for a in f[1].split('.') {
                        for pl in f[2].split('.') {
                            out.insert(format!("{p}-{a}-{pl}"));
                        }
                    }
                }
            }
            out
        };
        if expanded != fname_expanded {
            report.add(
                "error",
                "tag_mismatch",
                Some("WHEEL".into()),
                "filename tags disagree with WHEEL Tag declarations",
            );
        }
    }
    let filename_name = normalize_name(parts[0]);
    let filename_version = parts[1];
    if let Some((path, member)) = members
        .iter()
        .find(|(p, _)| p.ends_with(".dist-info/METADATA"))
    {
        let headers = parse_headers(&String::from_utf8_lossy(&member.data));
        if headers
            .get("name")
            .and_then(|v| v.first())
            .map(|v| normalize_name(v))
            != Some(filename_name)
        {
            report.add(
                "error",
                "filename_name_mismatch",
                Some(path.clone()),
                "wheel filename distribution disagrees with METADATA Name",
            );
        }
        if headers
            .get("version")
            .and_then(|v| v.first())
            .map(String::as_str)
            != Some(filename_version)
        {
            report.add(
                "error",
                "filename_version_mismatch",
                Some(path.clone()),
                "wheel filename version disagrees with METADATA Version",
            );
        }
    }
}

fn normalize_name(value: &str) -> String {
    let mut out = String::new();
    let mut separator = false;
    for c in value.chars() {
        if matches!(c, '-' | '_' | '.') {
            separator = true;
        } else {
            if separator && !out.is_empty() {
                out.push('-');
            }
            separator = false;
            out.extend(c.to_lowercase());
        }
    }
    out
}

fn populate_metadata(members: &BTreeMap<String, Member>, report: &mut Report) {
    if let Some((path, member)) = members
        .iter()
        .find(|(n, _)| n.ends_with(".dist-info/METADATA"))
    {
        let headers = parse_headers(&String::from_utf8_lossy(&member.data));
        report.normalized_name = headers
            .get("name")
            .and_then(|v| v.first())
            .map(|v| normalize_name(v));
        report.normalized_version = headers.get("version").and_then(|v| v.first()).cloned();
        report.dependencies = headers.get("requires-dist").cloned().unwrap_or_default();
        if let Some(name) = report.normalized_name.as_deref() {
            if let Some(dist) = path
                .split('/')
                .next()
                .and_then(|d| d.strip_suffix(".dist-info"))
            {
                let expected = dist.split_once('-').map(|(n, _)| n).unwrap_or(dist);
                if normalize_name(expected) != name {
                    report.add(
                        "error",
                        "metadata_name_mismatch",
                        Some(path.clone()),
                        "METADATA Name disagrees with dist-info directory",
                    );
                }
            }
        }
    }
    if let Some((_, member)) = members
        .iter()
        .find(|(n, _)| n.ends_with(".dist-info/WHEEL"))
    {
        let headers = parse_headers(&String::from_utf8_lossy(&member.data));
        report.tags = headers.get("tag").cloned().unwrap_or_default();
    }
}

pub fn plan_compatibility(report: &mut Report, python: &str, abi: &str, platform: &str) {
    let target = format!("{python}-{abi}-{platform}");
    report.compatibility = report
        .tags
        .iter()
        .map(|tag| {
            let mut fields = tag.split('-');
            let (p, a, pl) = (
                fields.next().unwrap_or(""),
                fields.next().unwrap_or(""),
                fields.next().unwrap_or(""),
            );
            let accepted = fields.next().is_none()
                && (p == python || p == "py3" && python.starts_with("cp3") || p == "py2.py3")
                && (a == abi || a == "none")
                && (pl == platform || pl == "any");
            format!(
                "{tag}: {} for {target}",
                if accepted { "accepted" } else { "rejected" }
            )
        })
        .collect();
    report.compatible = Some(
        report
            .compatibility
            .iter()
            .any(|s| s.contains(": accepted ")),
    );
}

fn validate_filename(name: &str, report: &mut Report) {
    if !name.ends_with(".whl") {
        report.add("error", "wheel_filename", None, "filename must end in .whl");
        return;
    }
    let parts: Vec<_> = name.trim_end_matches(".whl").split('-').collect();
    if parts.len() != 5 && parts.len() != 6 {
        report.add("error", "wheel_filename", None, "wheel filename must contain distribution, version, optional build, and three tag fields");
        return;
    }
    let tags = &parts[parts.len() - 3..];
    if tags
        .iter()
        .any(|tag| tag.is_empty() || tag.split('.').any(|x| x.is_empty()))
    {
        report.add(
            "error",
            "wheel_tags",
            None,
            "filename contains an empty platform tag component",
        );
    }
}

fn validate_metadata(members: &BTreeMap<String, Member>, report: &mut Report) {
    let metadata: Vec<_> = members
        .iter()
        .filter(|(n, _)| n.ends_with(".dist-info/METADATA"))
        .collect();
    let wheels: Vec<_> = members
        .iter()
        .filter(|(n, _)| n.ends_with(".dist-info/WHEEL"))
        .collect();
    if metadata.len() != 1 {
        report.add(
            "error",
            "metadata_count",
            None,
            "wheel must contain exactly one dist-info/METADATA",
        );
    }
    if wheels.len() != 1 {
        report.add(
            "error",
            "wheel_metadata_count",
            None,
            "wheel must contain exactly one dist-info/WHEEL",
        );
    }
    for (name, member) in metadata.iter().chain(wheels.iter()) {
        let text = String::from_utf8_lossy(&member.data);
        let headers = parse_headers(&text);
        if name.ends_with("METADATA")
            && (!headers.contains_key("metadata-version")
                || !headers.contains_key("name")
                || !headers.contains_key("version"))
        {
            report.add(
                "error",
                "metadata_headers",
                Some((*name).to_string()),
                "METADATA requires Metadata-Version, Name, and Version headers",
            );
        }
        if name.ends_with("WHEEL")
            && (!headers.contains_key("wheel-version") || !headers.contains_key("tag"))
        {
            report.add(
                "error",
                "wheel_headers",
                Some((*name).to_string()),
                "WHEEL requires Wheel-Version and at least one Tag header",
            );
        }
    }
    if metadata.len() == 1 && wheels.len() == 1 {
        let m = metadata[0].0.split('/').next().unwrap_or("");
        let w = wheels[0].0.split('/').next().unwrap_or("");
        if m != w {
            report.add(
                "error",
                "dist_info_mismatch",
                None,
                "METADATA and WHEEL must share a dist-info directory",
            );
        }
    }
}

fn parse_headers(text: &str) -> HashMap<String, Vec<String>> {
    let mut headers = HashMap::<String, Vec<String>>::new();
    let mut in_headers = true;
    for line in text.lines() {
        if line.is_empty() {
            in_headers = false;
        } else if in_headers {
            if let Some((name, value)) = line.split_once(':') {
                headers
                    .entry(name.trim().to_ascii_lowercase())
                    .or_default()
                    .push(value.trim().to_owned());
            }
        }
    }
    headers
}

fn validate_record(members: &BTreeMap<String, Member>, report: &mut Report) {
    let Some((record_path, record)) = members
        .iter()
        .find(|(n, _)| n.ends_with(".dist-info/RECORD"))
    else {
        report.add(
            "error",
            "record_missing",
            None,
            "wheel has no dist-info/RECORD",
        );
        return;
    };
    let mut rows = HashMap::new();
    for (line_number, line) in String::from_utf8_lossy(&record.data).lines().enumerate() {
        let fields: Vec<_> = line.split(',').collect();
        let [path, hash, size] = fields.as_slice() else {
            report.add(
                "error",
                "record_csv",
                Some(record_path.clone()),
                format!(
                    "RECORD row {} must have exactly three fields",
                    line_number + 1
                ),
            );
            continue;
        };
        if path.is_empty() || path.contains('"') {
            report.add(
                "error",
                "record_path",
                Some(record_path.clone()),
                "RECORD path is empty or has unsupported quoting",
            );
        }
        if rows
            .insert((*path).to_owned(), ((*hash).to_owned(), (*size).to_owned()))
            .is_some()
        {
            report.add(
                "error",
                "record_duplicate",
                Some((*path).to_owned()),
                "duplicate RECORD path",
            );
        }
    }
    for (path, member) in members {
        let Some((hash, size)) = rows.get(path) else {
            report.add(
                "error",
                "record_unlisted",
                Some(path.clone()),
                "archive member is absent from RECORD",
            );
            continue;
        };
        if path == record_path {
            if !hash.is_empty() || !size.is_empty() {
                report.add(
                    "error",
                    "record_self_hash",
                    Some(path.clone()),
                    "RECORD must have empty hash and size fields",
                );
            }
            continue;
        }
        if !hash.starts_with("sha256=") {
            report.add(
                "error",
                "record_hash_algorithm",
                Some(path.clone()),
                "RECORD must use SHA-256 hashes",
            );
        } else if hash != &format!("sha256={}", member.sha256) {
            report.add(
                "error",
                "record_hash",
                Some(path.clone()),
                "RECORD SHA-256 does not match member contents",
            );
        }
        if size.parse::<u64>().ok() != Some(member.size) {
            report.add(
                "error",
                "record_size",
                Some(path.clone()),
                "RECORD size does not match member size",
            );
        }
    }
    for path in rows.keys() {
        if !members.contains_key(path) {
            report.add(
                "error",
                "record_missing_member",
                Some(path.clone()),
                "RECORD references a member absent from archive",
            );
        }
    }
}
