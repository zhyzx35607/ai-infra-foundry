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
    pub max_central_directory_bytes: u64,
    pub max_metadata_bytes: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            entries: 10_000,
            compressed_bytes: 512 << 20,
            uncompressed_bytes: 1 << 30,
            member_bytes: 256 << 20,
            max_compression_ratio: 200,
            max_central_directory_bytes: 64 << 20,
            max_metadata_bytes: 4 << 20,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub severity: &'static str,
    pub code: &'static str,
    pub path: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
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
    pub native_extensions: Vec<NativeExtension>,
    pub targets: Vec<TargetResult>,
    pub top_level_modules: Vec<String>,
    pub entry_points: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NativeExtension {
    pub path: String,
    pub suffix: String,
    pub inferred_python_abi: Option<String>,
    pub assessment: String,
}

#[derive(Clone, Debug, serde::Deserialize, Serialize)]
pub struct Target {
    pub python: String,
    pub abi: String,
    pub platform: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct TargetResult {
    pub target: Target,
    pub compatible: bool,
    pub matching_tags: Vec<String>,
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
            evidence: None,
        });
    }
    fn add_evidence(
        &mut self,
        severity: &'static str,
        code: &'static str,
        path: Option<String>,
        message: impl Into<String>,
        evidence: impl Into<String>,
    ) {
        self.findings.push(Finding {
            severity,
            code,
            path,
            message: message.into(),
            evidence: Some(evidence.into()),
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
        native_extensions: vec![],
        targets: vec![],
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
    match central_directory_size(path, archive_len) {
        Some(Ok(directory_bytes)) if directory_bytes > limits.max_central_directory_bytes => {
            report.add(
                "error",
                "central_directory_limit",
                None,
                "ZIP central directory exceeds configured byte limit",
            );
            report.finish();
            return Ok(report);
        }
        Some(Err(())) => {
            report.add(
                "error",
                "central_directory_invalid",
                None,
                "ZIP central directory bounds are invalid",
            );
            report.finish();
            return Ok(report);
        }
        _ => {}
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
        if normalized != member_name || normalized.split('/').any(|p| p.is_empty() || p == ".") {
            report.add(
                "error",
                "suspicious_path",
                Some(member_name.clone()),
                "member path uses non-canonical separators or components",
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
                if size > limits.max_metadata_bytes {
                    report.add(
                        "error",
                        "metadata_limit",
                        Some(member_name.clone()),
                        "metadata member exceeds configured byte limit",
                    );
                    report.finish();
                    return Ok(report);
                }
                data.extend_from_slice(&buf[..n]);
            }
            if size == n as u64 && executable_content(&member_name, &buf[..n]) {
                report.add(
                    "warning",
                    "executable_content",
                    Some(member_name.clone()),
                    format!("executable or script-like content at byte offset {}", 0),
                );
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
    validate_member_consistency(&members, &mut report);
    validate_record(&members, &mut report);
    populate_metadata(&members, &mut report);
    inventory_native_extensions(&members, &mut report);
    inventory_surface(&members, &mut report);
    validate_filename_metadata(&name, &members, &mut report);
    report.finish();
    Ok(report)
}

fn inventory_native_extensions(members: &BTreeMap<String, Member>, report: &mut Report) {
    let filename_tags = report
        .wheel
        .strip_suffix(".whl")
        .map(|stem| stem.split('-').collect::<Vec<_>>())
        .filter(|parts| parts.len() >= 5)
        .map(|parts| parts[parts.len() - 3..].join("-"))
        .into_iter()
        .collect::<Vec<_>>();
    for path in members.keys() {
        let lower = path.to_ascii_lowercase();
        let suffix = [".abi3.so", ".so", ".pyd", ".dylib"]
            .into_iter()
            .find(|suffix| lower.ends_with(suffix));
        let Some(suffix) = suffix else { continue };
        let basename = path.rsplit('/').next().unwrap_or(path);
        let stem = basename.strip_suffix(suffix).unwrap_or(basename);
        let inferred = stem
            .split('.')
            .find(|part| {
                part.starts_with("cpython-") || part.starts_with("cp3") || part.starts_with("pypy")
            })
            .map(|abi| {
                if let Some(version) = abi.strip_prefix("cpython-") {
                    format!("cp{}", version.split('-').next().unwrap_or(version))
                } else if abi.starts_with("cp3") {
                    abi.split('-').next().unwrap_or(abi).to_owned()
                } else {
                    abi.to_owned()
                }
            });
        let assessment = if suffix == ".abi3.so" || inferred.as_deref() == Some("abi3") {
            "stable_abi_suffix"
        } else if inferred.is_some() {
            "interpreter_abi_suffix"
        } else {
            "abi_uncertain"
        };
        report.native_extensions.push(NativeExtension {
            path: path.clone(),
            suffix: suffix.to_owned(),
            inferred_python_abi: inferred,
            assessment: assessment.to_owned(),
        });
    }
    let mut conflicts = Vec::new();
    for extension in &mut report.native_extensions {
        if extension.suffix == ".abi3.so"
            && (!tags_declare_abi3(&report.tags) || !tags_declare_abi3(&filename_tags))
        {
            extension.assessment = "definite_tag_conflict".to_owned();
            conflicts.push((extension.path.clone(), "abi3".to_owned()));
            continue;
        }
        if let Some(abi) = extension.inferred_python_abi.as_deref() {
            if abi.starts_with("cp")
                && (!tags_declare_native_abi(&report.tags, abi)
                    || !tags_declare_native_abi(&filename_tags, abi))
            {
                extension.assessment = "definite_tag_conflict".to_owned();
                conflicts.push((extension.path.clone(), abi.to_owned()));
            }
        }
    }
    for (path, abi) in conflicts {
        report.add(
            "error",
            "native_extension_tag_conflict",
            Some(path),
            format!("native extension requires {abi}, which is absent from wheel Python tags"),
        );
    }
}

fn tags_declare_native_abi(tags: &[String], abi: &str) -> bool {
    tags.iter().any(|tag| {
        let fields: Vec<_> = tag.split('-').collect();
        fields.len() == 3
            && fields[0].split('.').any(|part| part == abi)
            && fields[1].split('.').any(|part| part == abi)
    })
}

fn tags_declare_abi3(tags: &[String]) -> bool {
    tags.iter().any(|tag| {
        let fields: Vec<_> = tag.split('-').collect();
        fields.len() == 3
            && fields[0].split('.').any(|part| part.starts_with("cp3"))
            && fields[1].split('.').any(|part| part == "abi3")
    })
}

fn validate_member_consistency(members: &BTreeMap<String, Member>, report: &mut Report) {
    for (suffix, required, code) in [
        (
            ".dist-info/WHEEL",
            &["wheel-version", "root-is-purelib", "tag"][..],
            "wheel_headers",
        ),
        (
            ".dist-info/METADATA",
            &["metadata-version", "name", "version"][..],
            "metadata_headers",
        ),
    ] {
        for (path, member) in members.iter().filter(|(p, _)| p.ends_with(suffix)) {
            let headers = parse_headers(&String::from_utf8_lossy(&member.data));
            let text = String::from_utf8_lossy(&member.data);
            for (line, raw) in text.lines().enumerate() {
                if let Some((key, _)) = raw.split_once(':') {
                    let key = key.trim().to_ascii_lowercase();
                    if headers.get(&key).is_some_and(|values| values.len() > 1)
                        && required.contains(&key.as_str())
                    {
                        report.add(
                            "error",
                            "metadata_duplicate_header",
                            Some(path.clone()),
                            format!("duplicate {key} header at line {}", line + 1),
                        );
                        break;
                    }
                }
            }
            for key in required {
                if !headers.contains_key(*key) {
                    report.add_evidence(
                        "error",
                        code,
                        Some(path.clone()),
                        format!("missing {key} header"),
                        format!("{suffix} header section"),
                    );
                }
            }
            if suffix.ends_with("WHEEL") {
                for (line, raw) in text
                    .lines()
                    .enumerate()
                    .filter(|(_, l)| l.to_ascii_lowercase().starts_with("tag:"))
                {
                    let tag = raw.split_once(':').map(|(_, v)| v.trim()).unwrap_or("");
                    if tag.split('-').count() != 3 || tag.split('-').any(str::is_empty) {
                        report.add_evidence(
                            "error",
                            "wheel_tag_syntax",
                            Some(path.clone()),
                            format!("invalid Tag declaration at line {}", line + 1),
                            format!("line {}, column 1", line + 1),
                        );
                    }
                }
            }
        }
    }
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

fn central_directory_size(path: &Path, archive_len: u64) -> Option<Result<u64, ()>> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 65_557;
    let mut file = std::fs::File::open(path).ok()?;
    let tail_len = archive_len.min(TAIL) as usize;
    file.seek(SeekFrom::Start(archive_len - tail_len as u64))
        .ok()?;
    let mut tail = vec![0; tail_len];
    file.read_exact(&mut tail).ok()?;
    let eocd = tail.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let directory_size =
        u32::from_le_bytes(tail.get(eocd + 12..eocd + 16)?.try_into().ok()?) as u64;
    let directory_offset =
        u32::from_le_bytes(tail.get(eocd + 16..eocd + 20)?.try_into().ok()?) as u64;
    if directory_size == u32::MAX as u64 || directory_offset == u32::MAX as u64 {
        if eocd < 20 {
            return Some(Err(()));
        }
        let locator = eocd - 20;
        if tail.get(locator..locator + 4)? != b"PK\x06\x07" {
            return Some(Err(()));
        }
        let zip64_offset =
            u64::from_le_bytes(tail.get(locator + 8..locator + 16)?.try_into().ok()?);
        file.seek(SeekFrom::Start(zip64_offset)).ok()?;
        let mut record = [0u8; 56];
        file.read_exact(&mut record).ok()?;
        if &record[..4] != b"PK\x06\x06" {
            return Some(Err(()));
        }
        let offset = u64::from_le_bytes(record[48..56].try_into().ok()?);
        let size = u64::from_le_bytes(record[40..48].try_into().ok()?);
        if offset.checked_add(size).is_none_or(|end| end > archive_len) {
            return Some(Err(()));
        }
        return Some(Ok(size));
    }
    if directory_offset
        .checked_add(directory_size)
        .is_none_or(|end| end > archive_len)
    {
        return Some(Err(()));
    }
    Some(Ok(directory_size))
}

fn executable_content(path: &str, bytes: &[u8]) -> bool {
    let lower = path.to_ascii_lowercase();
    bytes.starts_with(b"#!")
        || bytes.starts_with(b"MZ")
        || bytes.starts_with(b"\x7fELF")
        || lower.ends_with(".exe")
        || lower.ends_with(".dll")
        || lower.ends_with(".so")
        || lower.ends_with(".pyd")
        || lower.ends_with(".sh")
        || lower.ends_with(".bat")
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
            report.add_evidence(
                "error",
                "tag_mismatch",
                members
                    .keys()
                    .find(|p| p.ends_with(".dist-info/WHEEL"))
                    .cloned(),
                "filename tags disagree with WHEEL Tag declarations",
                "WHEEL Tag headers and wheel filename tag fields",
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
            report.add_evidence(
                "error",
                "filename_name_mismatch",
                Some(path.clone()),
                "wheel filename distribution disagrees with METADATA Name",
                "METADATA Name header (line 2 or later)",
            );
        }
        if headers
            .get("version")
            .and_then(|v| v.first())
            .map(String::as_str)
            != Some(filename_version)
        {
            report.add_evidence(
                "error",
                "filename_version_mismatch",
                Some(path.clone()),
                "wheel filename version disagrees with METADATA Version",
                "METADATA Version header (line 3 or later)",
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

pub fn evaluate_targets(report: &mut Report, targets: &[Target]) {
    let mut expanded = Vec::new();
    for tag in &report.tags {
        let fields: Vec<_> = tag.split('-').collect();
        if fields.len() != 3 {
            continue;
        }
        for py in fields[0].split('.') {
            for abi in fields[1].split('.') {
                for platform in fields[2].split('.') {
                    expanded.push(format!("{py}-{abi}-{platform}"));
                }
            }
        }
    }
    for target in targets {
        let python_digits = target
            .python
            .strip_prefix("cp")
            .unwrap_or(&target.python)
            .replace('.', "");
        let matching_tags = expanded
            .iter()
            .filter(|tag| {
                let fields: Vec<_> = tag.split('-').collect();
                if fields.len() != 3 {
                    return false;
                }
                let py_ok = fields[0] == target.python
                    || fields[0] == "py3" && target.python.starts_with("cp3")
                    || fields[0] == "py2.py3"
                    || fields[0] == format!("cp{python_digits}");
                let abi_ok = fields[1] == target.abi
                    || fields[1] == "none"
                    || fields[1] == "abi3" && target.python.starts_with("cp3");
                py_ok && abi_ok && (fields[2] == target.platform || fields[2] == "any")
            })
            .cloned()
            .collect::<Vec<_>>();
        let compatible = !matching_tags.is_empty();
        if !compatible {
            report.add(
                "error",
                "target_incompatible",
                None,
                format!(
                    "wheel tags do not support target {}-{}-{}",
                    target.python, target.abi, target.platform
                ),
            );
        }
        report.targets.push(TargetResult {
            target: target.clone(),
            compatible,
            matching_tags,
        });
    }
    report.targets.sort_by(|a, b| {
        (&a.target.python, &a.target.abi, &a.target.platform).cmp(&(
            &b.target.python,
            &b.target.abi,
            &b.target.platform,
        ))
    });
    report.compatible = Some(report.targets.iter().all(|target| target.compatible));
    report.finish();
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
            .insert(
                (*path).to_owned(),
                ((*hash).to_owned(), (*size).to_owned(), line_number + 1),
            )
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
        let Some((hash, size, row)) = rows.get(path) else {
            report.add(
                "error",
                "record_unlisted",
                Some(path.clone()),
                "archive member is absent from RECORD (member byte location 0)",
            );
            continue;
        };
        if path == record_path {
            if !hash.is_empty() || !size.is_empty() {
                report.add(
                    "error",
                    "record_self_hash",
                    Some(path.clone()),
                    format!("RECORD row {row}, fields 2-3, must have empty hash and size fields"),
                );
            }
            continue;
        }
        if !hash.starts_with("sha256=") {
            report.add(
                "error",
                "record_hash_algorithm",
                Some(path.clone()),
                format!("RECORD row {row}, field 2, must use SHA-256 hashes"),
            );
        } else if hash != &format!("sha256={}", member.sha256) {
            report.add_evidence(
                "error",
                "record_hash",
                Some(path.clone()),
                format!(
                    "RECORD row {row}, field 2, disagrees with member byte range 0..{}",
                    member.size
                ),
                format!(
                    "RECORD row {row}, field 2; archive member bytes 0..{}",
                    member.size
                ),
            );
        }
        if size.parse::<u64>().ok() != Some(member.size) {
            report.add_evidence(
                "error",
                "record_size",
                Some(path.clone()),
                format!(
                    "RECORD row {row}, field 3, disagrees with member byte range 0..{}",
                    member.size
                ),
                format!(
                    "RECORD row {row}, field 3; archive member bytes 0..{}",
                    member.size
                ),
            );
        }
    }
    for path in rows.keys() {
        if !members.contains_key(path) {
            report.add(
                "error",
                "record_missing_member",
                Some(path.clone()),
                format!(
                    "RECORD row {}, field 1, references a member absent from archive",
                    rows[path].2
                ),
            );
        }
    }
}
