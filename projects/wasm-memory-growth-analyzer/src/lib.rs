use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    io::{Read, Take},
    path::Path,
};

pub const PAGE_SIZE: u64 = 65_536;
pub const MAX_MODULE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SECTIONS: usize = 100_000;
pub const MAX_MEMORIES: usize = 100_000;
pub const MAX_IMPORTS: usize = 100_000;
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_INSTANCES: usize = 10_000;
pub const MAX_EVENTS: usize = 1_000_000;
pub const MAX_IDENTIFIER_BYTES: usize = 256;
const MAX_NAME_BYTES: usize = 1024 * 1024;
const MEMORY32_MAX_PAGES: u64 = 65_536;
const MEMORY64_MAX_PAGES: u64 = 1_u64 << 48;

#[derive(Debug)]
pub enum Error {
    Io(String),
    Json(String),
    Wasm(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(message) | Self::Json(message) | Self::Wasm(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Memory {
    pub initial: u64,
    pub maximum: Option<u64>,
    pub memory64: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub instances: Vec<Instance>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub name: String,
    pub memory_index: usize,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Allocate { bytes: u64 },
    Release { bytes: u64 },
    Grow { pages: u64 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub instance: String,
    pub event: Option<usize>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct InstanceSummary {
    pub name: String,
    pub initial_pages: u64,
    pub maximum_pages: Option<u64>,
    /// Highest committed linear-memory size reached by successful growth events.
    pub peak_pages: u64,
    pub final_pages: u64,
    pub peak_live_bytes: u64,
    /// `peak_live_bytes` rounded up to 64 KiB pages.
    pub peak_live_pages: u64,
    /// Highest observed live-byte fraction of the committed page capacity.
    pub peak_page_utilization: Option<f64>,
    pub peak_utilization_event: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub memories: Vec<Memory>,
    pub summaries: Vec<InstanceSummary>,
    pub findings: Vec<Finding>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, Error> {
        let value = *self
            .bytes
            .get(self.position)
            .ok_or_else(|| Error::Wasm("truncated WebAssembly encoding".into()))?;
        self.position += 1;
        Ok(value)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        let mut value = 0_u32;
        for index in 0..5 {
            let byte = self.byte()?;
            if index == 4 && byte & 0xf0 != 0 {
                return Err(Error::Wasm("u32 LEB128 overflow".into()));
            }
            value |= u32::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                if index > 0 && byte == 0 {
                    return Err(Error::Wasm("non-canonical u32 LEB128".into()));
                }
                return Ok(value);
            }
        }
        Err(Error::Wasm("unterminated u32 LEB128".into()))
    }

    fn u64(&mut self) -> Result<u64, Error> {
        let mut value = 0_u64;
        for index in 0..10 {
            let byte = self.byte()?;
            if index == 9 && byte & 0xfe != 0 {
                return Err(Error::Wasm("u64 LEB128 overflow".into()));
            }
            value |= u64::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                if index > 0 && byte == 0 {
                    return Err(Error::Wasm("non-canonical u64 LEB128".into()));
                }
                return Ok(value);
            }
        }
        Err(Error::Wasm("unterminated u64 LEB128".into()))
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let end = self
            .position
            .checked_add(length)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| Error::Wasm("section length exceeds available bytes".into()))?;
        let bytes = &self.bytes[self.position..end];
        self.position = end;
        Ok(bytes)
    }

    fn name(&mut self) -> Result<(), Error> {
        let length = self.u32()? as usize;
        if length > MAX_NAME_BYTES {
            return Err(Error::Wasm(format!(
                "name exceeds {MAX_NAME_BYTES} byte cap"
            )));
        }
        std::str::from_utf8(self.take(length)?)
            .map_err(|_| Error::Wasm("name is not valid UTF-8".into()))?;
        Ok(())
    }

    fn exhausted(&self) -> bool {
        self.position == self.bytes.len()
    }
}

#[derive(Clone, Copy)]
struct Limits {
    initial: u64,
    maximum: Option<u64>,
    memory64: bool,
}

fn read_memory_limits(reader: &mut Reader<'_>) -> Result<Limits, Error> {
    let flags = reader.u32()?;
    if flags & !0x7 != 0 {
        return Err(Error::Wasm(format!(
            "unsupported memory limits flags {flags:#x}"
        )));
    }
    let has_maximum = flags & 0x1 != 0;
    let shared = flags & 0x2 != 0;
    let memory64 = flags & 0x4 != 0;
    if shared && !has_maximum {
        return Err(Error::Wasm(
            "shared memory requires an explicit maximum".into(),
        ));
    }
    let initial = if memory64 {
        reader.u64()?
    } else {
        u64::from(reader.u32()?)
    };
    let maximum = if has_maximum {
        Some(if memory64 {
            reader.u64()?
        } else {
            u64::from(reader.u32()?)
        })
    } else {
        None
    };
    let address_limit = if memory64 {
        MEMORY64_MAX_PAGES
    } else {
        MEMORY32_MAX_PAGES
    };
    if initial > address_limit || maximum.is_some_and(|limit| limit > address_limit) {
        return Err(Error::Wasm(format!(
            "memory limits exceed the {}-bit WebAssembly page limit",
            if memory64 { 64 } else { 32 }
        )));
    }
    if maximum.is_some_and(|limit| limit < initial) {
        return Err(Error::Wasm("memory maximum is below initial size".into()));
    }
    Ok(Limits {
        initial,
        maximum,
        memory64,
    })
}

fn add_memory(memories: &mut Vec<Memory>, limits: Limits) -> Result<(), Error> {
    if memories.len() >= MAX_MEMORIES {
        return Err(Error::Wasm(format!(
            "memory count exceeds {MAX_MEMORIES} cap"
        )));
    }
    memories.push(Memory {
        initial: limits.initial,
        maximum: limits.maximum,
        memory64: limits.memory64,
    });
    Ok(())
}

fn parse_imports(section: &[u8], memories: &mut Vec<Memory>) -> Result<(), Error> {
    let mut reader = Reader {
        bytes: section,
        position: 0,
    };
    let count = reader.u32()? as usize;
    if count > MAX_IMPORTS {
        return Err(Error::Wasm(format!(
            "import count exceeds {MAX_IMPORTS} cap"
        )));
    }
    for _ in 0..count {
        reader.name()?;
        reader.name()?;
        match reader.byte()? {
            0 => {
                reader.u32()?;
            }
            1 => {
                let reference_type = reader.byte()?;
                if reference_type != 0x70 && reference_type != 0x6f {
                    return Err(Error::Wasm(format!(
                        "unsupported table reference type {reference_type:#x}"
                    )));
                }
                let flags = reader.u32()?;
                if flags & !1 != 0 {
                    return Err(Error::Wasm(format!("unsupported table limits flags {flags:#x}")));
                }
                let initial = reader.u32()?;
                let maximum = if flags & 1 != 0 {
                    Some(reader.u32()?)
                } else {
                    None
                };
                if maximum.is_some_and(|limit| limit < initial) {
                    return Err(Error::Wasm("table maximum is below initial size".into()));
                }
            }
            2 => add_memory(memories, read_memory_limits(&mut reader)?)?,
            3 => {
                let value_type = reader.byte()?;
                if !matches!(value_type, 0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f) {
                    return Err(Error::Wasm(format!(
                        "unsupported global value type {value_type:#x}"
                    )));
                }
                if reader.byte()? > 1 {
                    return Err(Error::Wasm("invalid global mutability encoding".into()));
                }
            }
            kind => {
                return Err(Error::Wasm(format!(
                    "unsupported import kind {kind}; only core function, table, memory, and global imports are handled"
                )))
            }
        }
    }
    if !reader.exhausted() {
        return Err(Error::Wasm("trailing bytes in import section".into()));
    }
    Ok(())
}

/// Parse memory declarations from a bounded core WebAssembly 1.0 module.
///
/// The function never instantiates or executes module code. It validates the
/// module framing and all imports needed to locate memory indices, then reads
/// imported and defined memory limits in their WebAssembly index order.
pub fn parse_module(data: &[u8]) -> Result<Vec<Memory>, Error> {
    if data.len() > MAX_MODULE_BYTES {
        return Err(Error::Wasm(format!(
            "module exceeds {MAX_MODULE_BYTES} byte cap"
        )));
    }
    if data.get(..8) != Some(b"\0asm\x01\0\0\0") {
        return Err(Error::Wasm(
            "invalid WebAssembly magic or unsupported version".into(),
        ));
    }

    let mut reader = Reader {
        bytes: data,
        position: 8,
    };
    let mut memories = Vec::new();
    let mut section_count = 0;
    let mut last_rank = 0;

    while !reader.exhausted() {
        section_count += 1;
        if section_count > MAX_SECTIONS {
            return Err(Error::Wasm(format!(
                "section count exceeds {MAX_SECTIONS} cap"
            )));
        }
        let section_id = reader.byte()?;
        let section_len = reader.u32()? as usize;
        if section_len > MAX_MODULE_BYTES {
            return Err(Error::Wasm(format!(
                "section exceeds {MAX_MODULE_BYTES} byte cap"
            )));
        }
        let section = reader.take(section_len)?;

        if section_id == 0 {
            let mut custom = Reader {
                bytes: section,
                position: 0,
            };
            custom.name()?;
            continue;
        }
        let rank = match section_id {
            1..=9 => section_id,
            12 => 10,
            10 => 11,
            11 => 12,
            other => return Err(Error::Wasm(format!("unsupported core section id {other}"))),
        };
        if rank <= last_rank {
            return Err(Error::Wasm(format!(
                "duplicate or out-of-order core section id {section_id}"
            )));
        }
        last_rank = rank;

        match section_id {
            2 => {
                parse_imports(section, &mut memories)?;
            }
            5 => {
                let mut memory_section = Reader {
                    bytes: section,
                    position: 0,
                };
                let count = memory_section.u32()? as usize;
                if count > MAX_MEMORIES.saturating_sub(memories.len()) {
                    return Err(Error::Wasm(format!(
                        "memory count exceeds {MAX_MEMORIES} cap"
                    )));
                }
                for _ in 0..count {
                    add_memory(&mut memories, read_memory_limits(&mut memory_section)?)?;
                }
                if !memory_section.exhausted() {
                    return Err(Error::Wasm("trailing bytes in memory section".into()));
                }
            }
            _ => {}
        }
    }
    Ok(memories)
}

pub fn parse_module_file(path: &Path) -> Result<Vec<Memory>, Error> {
    let file = File::open(path).map_err(|error| Error::Io(error.to_string()))?;
    let bytes = read_capped(file, MAX_MODULE_BYTES, "module")?;
    parse_module(&bytes)
}

fn read_capped<R: Read>(reader: R, cap: usize, label: &str) -> Result<Vec<u8>, Error> {
    let mut limited: Take<R> = reader.take((cap as u64).saturating_add(1));
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|error| Error::Io(error.to_string()))?;
    if bytes.len() > cap {
        return Err(Error::Io(format!("{label} exceeds {cap} byte cap")));
    }
    Ok(bytes)
}

pub fn parse_manifest(data: &[u8]) -> Result<Manifest, Error> {
    if data.len() > MAX_MANIFEST_BYTES {
        return Err(Error::Json(format!(
            "manifest exceeds {MAX_MANIFEST_BYTES} byte cap"
        )));
    }
    let manifest: Manifest =
        serde_json::from_slice(data).map_err(|error| Error::Json(error.to_string()))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

pub fn parse_manifest_file(path: &Path) -> Result<Manifest, Error> {
    let file = File::open(path).map_err(|error| Error::Io(error.to_string()))?;
    parse_manifest(&read_capped(file, MAX_MANIFEST_BYTES, "manifest")?)
}

fn validate_manifest(manifest: &Manifest) -> Result<(), Error> {
    if manifest.instances.len() > MAX_INSTANCES {
        return Err(Error::Json(format!(
            "instance count exceeds {MAX_INSTANCES} cap"
        )));
    }
    let mut names = HashSet::with_capacity(manifest.instances.len());
    let mut event_count = 0_usize;
    for instance in &manifest.instances {
        if instance.name.is_empty()
            || instance.name.len() > MAX_IDENTIFIER_BYTES
            || instance.name.chars().any(char::is_control)
        {
            return Err(Error::Json(format!(
                "instance name must be non-empty, at most {MAX_IDENTIFIER_BYTES} bytes, and contain no control characters"
            )));
        }
        if !names.insert(instance.name.as_str()) {
            return Err(Error::Json(format!(
                "duplicate instance name {:?}",
                instance.name
            )));
        }
        event_count = event_count
            .checked_add(instance.events.len())
            .ok_or_else(|| Error::Json("event count overflow".into()))?;
        if event_count > MAX_EVENTS {
            return Err(Error::Json(format!("event count exceeds {MAX_EVENTS} cap")));
        }
    }
    Ok(())
}

pub fn analyze(
    memories: Vec<Memory>,
    manifest: Manifest,
    max_pages: Option<u64>,
    headroom_ratio: f64,
    hotspot_pages: u64,
) -> Report {
    let mut findings = Vec::new();
    let mut summaries = Vec::new();
    let valid_headroom = headroom_ratio.is_finite() && (0.0..=1.0).contains(&headroom_ratio);
    if !valid_headroom {
        findings.push(Finding {
            code: "invalid_analysis_config".into(),
            instance: String::new(),
            event: None,
            message: "headroom ratio must be finite and between 0 and 1".into(),
        });
    }

    for instance in manifest.instances {
        let Some(memory) = memories.get(instance.memory_index) else {
            findings.push(Finding {
                code: "invalid_memory_index".into(),
                instance: instance.name,
                event: None,
                message: "instance references missing memory".into(),
            });
            continue;
        };

        let address_limit = if memory.memory64 {
            MEMORY64_MAX_PAGES
        } else {
            MEMORY32_MAX_PAGES
        };
        let mut pages = memory.initial;
        let mut peak_pages = memory.initial;
        let mut live_bytes = 0_u64;
        let mut peak_live_bytes = 0_u64;
        let mut peak_page_utilization = None;
        let mut peak_utilization_event = None;
        observe_utilization(
            live_bytes,
            pages,
            None,
            &mut peak_page_utilization,
            &mut peak_utilization_event,
        );

        if let Some(limit) = max_pages {
            if memory.initial > limit {
                findings.push(Finding {
                    code: "maximum_bound_violation".into(),
                    instance: instance.name.clone(),
                    event: None,
                    message: format!(
                        "initial size {} pages exceeds configured maximum {limit}",
                        memory.initial
                    ),
                });
            }
            if memory.maximum.is_some_and(|maximum| maximum > limit) {
                findings.push(Finding {
                    code: "maximum_bound_violation".into(),
                    instance: instance.name.clone(),
                    event: None,
                    message: format!(
                        "module maximum {} pages exceeds configured maximum {limit}",
                        memory.maximum.unwrap_or_default()
                    ),
                });
            }
        }

        for (event_index, event) in instance.events.iter().enumerate() {
            match *event {
                Event::Allocate { bytes } => match live_bytes.checked_add(bytes) {
                    Some(total) => {
                        live_bytes = total;
                        peak_live_bytes = peak_live_bytes.max(live_bytes);
                        let committed_bytes = u128::from(pages) * u128::from(PAGE_SIZE);
                        if u128::from(live_bytes) > committed_bytes {
                            findings.push(Finding {
                                code: "allocation_exceeds_memory_capacity".into(),
                                instance: instance.name.clone(),
                                event: Some(event_index),
                                message: format!(
                                    "{live_bytes} live bytes exceed the {pages}-page committed memory capacity"
                                ),
                            });
                        }
                    }
                    None => findings.push(Finding {
                        code: "allocation_overflow".into(),
                        instance: instance.name.clone(),
                        event: Some(event_index),
                        message: "live allocation byte count overflows u64; event was not applied"
                            .into(),
                    }),
                },
                Event::Release { bytes } => {
                    if bytes > live_bytes {
                        findings.push(Finding {
                            code: "unmatched_release".into(),
                            instance: instance.name.clone(),
                            event: Some(event_index),
                            message: format!(
                                "release of {bytes} bytes exceeds {live_bytes} live bytes; live allocation is reset to zero"
                            ),
                        });
                        live_bytes = 0;
                    } else {
                        live_bytes -= bytes;
                    }
                }
                Event::Grow { pages: delta } => {
                    let attempted = pages.checked_add(delta);
                    let mut reasons = Vec::new();
                    match attempted {
                        None => reasons.push("page count overflows u64".to_owned()),
                        Some(attempted_pages) => {
                            if attempted_pages > address_limit {
                                reasons.push(format!(
                                    "attempted size {attempted_pages} exceeds the {address_limit}-page address limit"
                                ));
                            }
                            if memory
                                .maximum
                                .is_some_and(|maximum| attempted_pages > maximum)
                            {
                                reasons.push(format!(
                                    "attempted size {attempted_pages} exceeds module maximum {}",
                                    memory.maximum.unwrap_or_default()
                                ));
                            }
                            if max_pages.is_some_and(|maximum| attempted_pages > maximum) {
                                let maximum = max_pages.unwrap_or_default();
                                reasons.push(format!(
                                    "attempted size {attempted_pages} exceeds configured maximum {maximum}"
                                ));
                                findings.push(Finding {
                                    code: "maximum_bound_violation".into(),
                                    instance: instance.name.clone(),
                                    event: Some(event_index),
                                    message: format!(
                                        "growth would exceed configured maximum {maximum} pages"
                                    ),
                                });
                            }
                        }
                    }
                    if reasons.is_empty() {
                        if let Some(attempted_pages) = attempted {
                            pages = attempted_pages;
                            peak_pages = peak_pages.max(pages);
                        }
                    } else {
                        findings.push(Finding {
                            code: "growth_failure_risk".into(),
                            instance: instance.name.clone(),
                            event: Some(event_index),
                            message: format!(
                                "growth from {pages} by {delta} pages is expected to fail: {}",
                                reasons.join("; ")
                            ),
                        });
                    }
                }
            }
            observe_utilization(
                live_bytes,
                pages,
                Some(event_index),
                &mut peak_page_utilization,
                &mut peak_utilization_event,
            );
        }

        if valid_headroom {
            if let Some(maximum) = memory.maximum {
                let unused_ratio =
                    (maximum.saturating_sub(peak_pages) as f64) / maximum.max(1) as f64;
                if unused_ratio > headroom_ratio {
                    findings.push(Finding {
                        code: "excessive_reserved_headroom".into(),
                        instance: instance.name.clone(),
                        event: None,
                        message: format!(
                            "module maximum {maximum} pages leaves {} pages above peak",
                            maximum.saturating_sub(peak_pages)
                        ),
                    });
                }
            }
        }
        if hotspot_pages > 0 && peak_pages >= hotspot_pages {
            findings.push(Finding {
                code: "peak_memory_hotspot".into(),
                instance: instance.name.clone(),
                event: None,
                message: format!("peak reached {peak_pages} pages"),
            });
        }
        summaries.push(InstanceSummary {
            name: instance.name,
            initial_pages: memory.initial,
            maximum_pages: memory.maximum,
            peak_pages,
            final_pages: pages,
            peak_live_bytes,
            peak_live_pages: bytes_to_pages(peak_live_bytes),
            peak_page_utilization,
            peak_utilization_event,
        });
    }
    Report {
        memories,
        summaries,
        findings,
    }
}

fn bytes_to_pages(bytes: u64) -> u64 {
    bytes.div_ceil(PAGE_SIZE)
}

fn observe_utilization(
    live_bytes: u64,
    pages: u64,
    event_index: Option<usize>,
    peak: &mut Option<f64>,
    peak_event: &mut Option<usize>,
) {
    if pages == 0 {
        return;
    }
    let capacity = (u128::from(pages) * u128::from(PAGE_SIZE)) as f64;
    let utilization = live_bytes as f64 / capacity;
    if peak.is_none_or(|current| utilization > current) {
        *peak = Some(utilization);
        *peak_event = event_index;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(flags: u8, initial: u8, maximum: Option<u8>) -> Vec<u8> {
        let mut payload = vec![1, flags, initial];
        if let Some(maximum) = maximum {
            payload.push(maximum);
        }
        let mut bytes = b"\0asm\x01\0\0\0\x05".to_vec();
        bytes.push(payload.len() as u8);
        bytes.extend(payload);
        bytes
    }

    #[test]
    fn parses_limits_and_rejects_shared_memory_without_maximum() {
        assert_eq!(
            parse_module(&module(1, 2, Some(8))).unwrap(),
            vec![Memory {
                initial: 2,
                maximum: Some(8),
                memory64: false
            }]
        );
        assert!(parse_module(&module(2, 2, None)).is_err());
    }

    #[test]
    fn retains_successful_growth_and_locates_a_failed_attempt() {
        let report = analyze(
            vec![Memory {
                initial: 2,
                maximum: Some(3),
                memory64: false,
            }],
            Manifest {
                instances: vec![Instance {
                    name: "worker".into(),
                    memory_index: 0,
                    events: vec![Event::Grow { pages: 1 }, Event::Grow { pages: 1 }],
                }],
            },
            None,
            1.0,
            100,
        );
        assert_eq!(report.summaries[0].peak_pages, 3);
        assert_eq!(report.summaries[0].final_pages, 3);
        assert_eq!(report.findings[0].event, Some(1));
    }
}
