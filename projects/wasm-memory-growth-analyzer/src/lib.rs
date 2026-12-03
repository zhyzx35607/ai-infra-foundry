use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

pub const PAGE_SIZE: u64 = 65_536;
const MAX_MODULE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SECTIONS: usize = 100_000;
const MAX_MEMORIES: u32 = 100_000;

#[derive(Debug)]
pub enum Error {
    Io(String),
    Json(String),
    Wasm(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(s) | Self::Json(s) | Self::Wasm(s) => f.write_str(s),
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
pub struct Manifest {
    pub instances: Vec<Instance>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Instance {
    pub name: String,
    pub memory_index: usize,
    pub events: Vec<Event>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Event {
    Allocate { bytes: u64 },
    Release { bytes: u64 },
    Grow { pages: u64 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub code: String,
    pub instance: String,
    pub event: Option<usize>,
    pub message: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstanceSummary {
    pub name: String,
    pub initial_pages: u64,
    pub maximum_pages: Option<u64>,
    pub peak_pages: u64,
    pub final_pages: u64,
    pub peak_live_bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub memories: Vec<Memory>,
    pub summaries: Vec<InstanceSummary>,
    pub findings: Vec<Finding>,
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, Error> {
        let v = *self
            .b
            .get(self.p)
            .ok_or_else(|| Error::Wasm("truncated WebAssembly encoding".into()))?;
        self.p += 1;
        Ok(v)
    }
    fn u32(&mut self) -> Result<u32, Error> {
        let mut out = 0u32;
        for i in 0..5 {
            let b = self.byte()?;
            if i == 4 && b & 0xf0 != 0 {
                return Err(Error::Wasm("u32 LEB128 overflow".into()));
            }
            out |= ((b & 0x7f) as u32) << (7 * i);
            if b & 0x80 == 0 {
                if i > 0 && b == 0 {
                    return Err(Error::Wasm("non-canonical u32 LEB128".into()));
                }
                return Ok(out);
            }
        }
        Err(Error::Wasm("unterminated u32 LEB128".into()))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        let mut out = 0u64;
        for i in 0..10 {
            let b = self.byte()?;
            if i == 9 && b & 0xfe != 0 {
                return Err(Error::Wasm("u64 LEB128 overflow".into()));
            }
            out |= ((b & 0x7f) as u64) << (7 * i);
            if b & 0x80 == 0 {
                if i > 0 && b == 0 {
                    return Err(Error::Wasm("non-canonical u64 LEB128".into()));
                }
                return Ok(out);
            }
        }
        Err(Error::Wasm("unterminated u64 LEB128".into()))
    }
}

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
    let mut r = Reader { b: data, p: 8 };
    let mut memories = Vec::new();
    let mut count = 0;
    while r.p < r.b.len() {
        count += 1;
        if count > MAX_SECTIONS {
            return Err(Error::Wasm("section count cap exceeded".into()));
        }
        let id = r.byte()?;
        let len = r.u32()? as usize;
        let end =
            r.p.checked_add(len)
                .filter(|e| *e <= data.len())
                .ok_or_else(|| Error::Wasm("section length exceeds module".into()))?;
        if id == 5 {
            let mut s = Reader {
                b: &data[r.p..end],
                p: 0,
            };
            let n = s.u32()?;
            if n > MAX_MEMORIES {
                return Err(Error::Wasm("memory count cap exceeded".into()));
            }
            for _ in 0..n {
                let flags = s.u32()?;
                if flags & !0x7 != 0 || flags & 0x4 != 0 {
                    return Err(Error::Wasm(format!(
                        "unsupported memory limits flags {flags:#x}"
                    )));
                }
                let memory64 = flags & 0x2 != 0;
                let initial = if memory64 { s.u64()? } else { s.u32()? as u64 };
                let maximum = if flags & 1 != 0 {
                    Some(if memory64 { s.u64()? } else { s.u32()? as u64 })
                } else {
                    None
                };
                if maximum.is_some_and(|m| m < initial) {
                    return Err(Error::Wasm("memory maximum is below initial size".into()));
                }
                if !memory64 && (initial > 65_536 || maximum.is_some_and(|m| m > 65_536)) {
                    return Err(Error::Wasm(
                        "32-bit memory exceeds WebAssembly page limit".into(),
                    ));
                }
                memories.push(Memory {
                    initial,
                    maximum,
                    memory64,
                });
            }
            if s.p != s.b.len() {
                return Err(Error::Wasm("trailing bytes in memory section".into()));
            }
        }
        r.p = end;
    }
    Ok(memories)
}
pub fn parse_module_file(path: &Path) -> Result<Vec<Memory>, Error> {
    let b = fs::read(path).map_err(|e| Error::Io(e.to_string()))?;
    parse_module(&b)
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
    for inst in manifest.instances {
        let Some(mem) = memories.get(inst.memory_index) else {
            findings.push(Finding {
                code: "invalid_memory_index".into(),
                instance: inst.name,
                event: None,
                message: "instance references missing memory".into(),
            });
            continue;
        };
        let (mut pages, mut peak, mut live, mut peak_live) = (mem.initial, mem.initial, 0u64, 0u64);
        for (i, event) in inst.events.iter().enumerate() {
            match *event {
                Event::Allocate { bytes } => {
                    live = live.saturating_add(bytes);
                    peak_live = peak_live.max(live);
                }
                Event::Release { bytes } => {
                    live = live.saturating_sub(bytes);
                }
                Event::Grow { pages: delta } => {
                    let attempted = pages.saturating_add(delta);
                    if mem.maximum.is_some_and(|m| attempted > m)
                        || max_pages.is_some_and(|m| attempted > m)
                    {
                        findings.push(Finding { code: "growth_failure_risk".into(), instance: inst.name.clone(), event: Some(i), message: format!("growth from {pages} by {delta} pages exceeds configured/module maximum") });
                    } else {
                        pages = attempted;
                        peak = peak.max(pages);
                    }
                }
            }
        }
        if let Some(limit) = max_pages {
            if peak > limit {
                findings.push(Finding {
                    code: "maximum_bound_violation".into(),
                    instance: inst.name.clone(),
                    event: None,
                    message: format!("peak {peak} pages exceeds configured maximum {limit}"),
                });
            }
        }
        if let Some(max) = mem.maximum {
            if max > 0 && (max.saturating_sub(peak) as f64) / (max as f64) > headroom_ratio {
                findings.push(Finding {
                    code: "excessive_reserved_headroom".into(),
                    instance: inst.name.clone(),
                    event: None,
                    message: format!(
                        "module maximum {max} pages leaves {} pages above peak",
                        max.saturating_sub(peak)
                    ),
                });
            }
        }
        if peak >= hotspot_pages {
            findings.push(Finding {
                code: "peak_memory_hotspot".into(),
                instance: inst.name.clone(),
                event: None,
                message: format!("peak reached {peak} pages"),
            });
        }
        summaries.push(InstanceSummary {
            name: inst.name,
            initial_pages: mem.initial,
            maximum_pages: mem.maximum,
            peak_pages: peak,
            final_pages: pages,
            peak_live_bytes: peak_live,
        });
    }
    Report {
        memories,
        summaries,
        findings,
    }
}
pub fn parse_manifest_file(path: &Path) -> Result<Manifest, Error> {
    let b = fs::read(path).map_err(|e| Error::Io(e.to_string()))?;
    serde_json::from_slice(&b).map_err(|e| Error::Json(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn module(flags: u8, init: u8, max: Option<u8>) -> Vec<u8> {
        let mut payload = vec![1, flags, init];
        if let Some(m) = max {
            payload.push(m)
        }
        let mut b = b"\0asm\x01\0\0\0\x05".to_vec();
        b.push(payload.len() as u8);
        b.extend(payload);
        b
    }
    #[test]
    fn parses_bounds_and_rejects_unsupported_limits() {
        assert_eq!(
            parse_module(&module(1, 2, Some(8))).unwrap(),
            vec![Memory {
                initial: 2,
                maximum: Some(8),
                memory64: false
            }]
        );
        assert!(parse_module(&module(4, 2, None)).is_err());
    }
    #[test]
    fn simulates_peak_pages_and_failed_growth_location() {
        let report = analyze(
            vec![Memory {
                initial: 2,
                maximum: Some(5),
                memory64: false,
            }],
            Manifest {
                instances: vec![Instance {
                    name: "worker".into(),
                    memory_index: 0,
                    events: vec![Event::Grow { pages: 2 }, Event::Grow { pages: 2 }],
                }],
            },
            None,
            0.8,
            99,
        );
        assert_eq!(report.summaries[0].peak_pages, 4);
        assert_eq!(report.findings[0].event, Some(1));
    }
}
