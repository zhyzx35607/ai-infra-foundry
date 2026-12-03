//! Canonical, bounded schema for runtime-neutral WebAssembly instance state.
//!
//! The schema contains captured state only. It does not parse or execute a Wasm
//! module, and values which belong to a host are represented as opaque handles.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{self, Write};

pub const FORMAT_VERSION: u32 = 1;
pub const PAGE_SIZE: usize = 65_536;
const PAGE_SIZE_U64: u64 = PAGE_SIZE as u64;

/// Bounds applied to every decoded or constructed snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Maximum canonical JSON representation size.
    pub max_snapshot_bytes: usize,
    pub max_memory_pages: u64,
    pub max_globals: usize,
    pub max_tables: usize,
    pub max_table_entries: usize,
    pub max_data_segments: usize,
    pub max_segment_bytes: usize,
    pub max_handles: usize,
    pub max_handle_state_bytes: usize,
    pub max_string_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_snapshot_bytes: 64 * 1024 * 1024,
            max_memory_pages: 1024,
            max_globals: 4096,
            max_tables: 128,
            max_table_entries: 1_000_000,
            max_data_segments: 65_536,
            max_segment_bytes: 16 * 1024 * 1024,
            max_handles: 65_536,
            max_handle_state_bytes: 16 * 1024 * 1024,
            max_string_bytes: 4096,
        }
    }
}

/// A complete point-in-time snapshot. Vectors are canonicalized by their stable
/// indices (or handle id); memory pages always cover `0..pages.len()`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub format_version: u32,
    pub module: ModuleIdentity,
    pub memory: MemorySnapshot,
    pub globals: Vec<GlobalState>,
    pub tables: Vec<TableSnapshot>,
    pub data_segments: Vec<DataSegment>,
    pub handles: Vec<HostHandle>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModuleIdentity {
    /// Lowercase hexadecimal SHA-256 fingerprint of the module bytes.
    pub fingerprint: String,
    /// Optional diagnostic name; compatibility is determined by the fingerprint.
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemorySnapshot {
    pub index: u32,
    pub page_size: u64,
    pub minimum_pages: u64,
    pub maximum_pages: Option<u64>,
    pub pages: Vec<MemoryPage>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryPage {
    pub index: u64,
    /// Exactly one WebAssembly page (65,536 bytes). JSON uses a byte-number array.
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GlobalType {
    I32,
    I64,
    F32,
    F64,
    V128,
    FuncRef,
    ExternRef,
}

/// Global values store floating-point payloads as raw bits, preserving NaNs and
/// signed zero across runtimes without interpreting them.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    deny_unknown_fields,
    tag = "type",
    content = "value",
    rename_all = "snake_case"
)]
pub enum GlobalValue {
    I32(u32),
    I64(u64),
    F32(u32),
    F64(u64),
    V128([u64; 2]),
    FuncRef(Option<u32>),
    ExternRef(Option<String>),
}

impl GlobalValue {
    pub fn value_type(&self) -> GlobalType {
        match self {
            Self::I32(_) => GlobalType::I32,
            Self::I64(_) => GlobalType::I64,
            Self::F32(_) => GlobalType::F32,
            Self::F64(_) => GlobalType::F64,
            Self::V128(_) => GlobalType::V128,
            Self::FuncRef(_) => GlobalType::FuncRef,
            Self::ExternRef(_) => GlobalType::ExternRef,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GlobalState {
    pub index: u32,
    pub name: Option<String>,
    pub mutable: bool,
    pub value: GlobalValue,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TableElementType {
    FuncRef,
    ExternRef,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    deny_unknown_fields,
    tag = "kind",
    content = "value",
    rename_all = "snake_case"
)]
pub enum TableEntry {
    Null,
    FuncRef(u32),
    HostHandle(String),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TableSnapshot {
    pub index: u32,
    pub element_type: TableElementType,
    pub minimum: u64,
    pub maximum: Option<u64>,
    pub entries: Vec<TableEntry>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DataSegmentMode {
    Active,
    Passive,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DataSegment {
    pub index: u32,
    pub mode: DataSegmentMode,
    /// Active data targets the one captured linear memory; passive data has no target.
    pub memory_index: Option<u32>,
    pub offset: Option<u64>,
    pub dropped: bool,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HostHandle {
    /// Stable identifier used by global/table references within this snapshot.
    pub id: String,
    pub owner: String,
    pub kind: String,
    pub transferable: bool,
    /// Opaque host-owned state. The planner stores and compares it, but never opens it.
    pub state: Vec<u8>,
}

impl Snapshot {
    /// Validate schema invariants and enforce the serialized-size bound before use.
    pub fn validate(&self, limits: &Limits) -> Result<()> {
        if self.format_version != FORMAT_VERSION {
            return Err(Error::Invalid(format!(
                "unsupported format version {} (expected {FORMAT_VERSION})",
                self.format_version
            )));
        }
        validate_text(
            "module fingerprint",
            &self.module.fingerprint,
            limits,
            false,
        )?;
        if self.module.fingerprint.len() != 64
            || !self
                .module
                .fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(Error::Invalid(
                "module fingerprint must be 64 lowercase hexadecimal characters".into(),
            ));
        }
        if let Some(name) = &self.module.name {
            validate_text("module name", name, limits, true)?;
        }

        self.validate_memory(limits)?;
        self.validate_globals(limits)?;
        self.validate_tables(limits)?;
        self.validate_data_segments(limits)?;
        self.validate_handles(limits)?;
        self.validate_references()?;

        let mut counter = BoundedCounter::new(limits.max_snapshot_bytes);
        match serde_json::to_writer(&mut counter, self) {
            Ok(()) => Ok(()),
            Err(_) if counter.exceeded => Err(Error::Bounds(format!(
                "canonical JSON exceeds {} bytes",
                limits.max_snapshot_bytes
            ))),
            Err(error) => Err(Error::Serialization(error.to_string())),
        }
    }

    fn validate_memory(&self, limits: &Limits) -> Result<()> {
        let memory = &self.memory;
        if memory.page_size != PAGE_SIZE_U64 {
            return Err(Error::Invalid(format!(
                "memory {} page size must be {PAGE_SIZE_U64}",
                memory.index
            )));
        }
        let current_pages = u64::try_from(memory.pages.len())
            .map_err(|_| Error::Bounds("memory page count does not fit u64".into()))?;
        if current_pages > limits.max_memory_pages {
            return Err(Error::Bounds(format!(
                "memory has {current_pages} pages; limit is {}",
                limits.max_memory_pages
            )));
        }
        if memory.minimum_pages > limits.max_memory_pages
            || memory
                .maximum_pages
                .is_some_and(|maximum| maximum > limits.max_memory_pages)
        {
            return Err(Error::Bounds(format!(
                "memory limits exceed {} pages",
                limits.max_memory_pages
            )));
        }
        if memory.minimum_pages > current_pages {
            return Err(Error::Invalid(format!(
                "memory has {current_pages} pages below its minimum {}",
                memory.minimum_pages
            )));
        }
        if let Some(maximum) = memory.maximum_pages {
            if memory.minimum_pages > maximum || current_pages > maximum {
                return Err(Error::Invalid(format!(
                    "memory page count or minimum exceeds maximum {maximum}"
                )));
            }
        }
        for (expected, page) in memory.pages.iter().enumerate() {
            if page.index != expected as u64 {
                return Err(Error::Invalid(format!(
                    "memory page indexes must be contiguous from zero (expected {expected}, found {})",
                    page.index
                )));
            }
            if page.bytes.len() != PAGE_SIZE {
                return Err(Error::Invalid(format!(
                    "memory page {} has {} bytes; expected {PAGE_SIZE}",
                    page.index,
                    page.bytes.len()
                )));
            }
        }
        Ok(())
    }

    fn validate_globals(&self, limits: &Limits) -> Result<()> {
        if self.globals.len() > limits.max_globals {
            return Err(Error::Bounds(format!(
                "global count {} exceeds {}",
                self.globals.len(),
                limits.max_globals
            )));
        }
        require_strictly_increasing(self.globals.iter().map(|global| global.index), "global")?;
        for global in &self.globals {
            if let Some(name) = &global.name {
                validate_text("global name", name, limits, true)?;
            }
            if let GlobalValue::ExternRef(Some(id)) = &global.value {
                validate_text("global host-handle reference", id, limits, false)?;
            }
        }
        Ok(())
    }

    fn validate_tables(&self, limits: &Limits) -> Result<()> {
        if self.tables.len() > limits.max_tables {
            return Err(Error::Bounds(format!(
                "table count {} exceeds {}",
                self.tables.len(),
                limits.max_tables
            )));
        }
        require_strictly_increasing(self.tables.iter().map(|table| table.index), "table")?;
        for table in &self.tables {
            if table.entries.len() > limits.max_table_entries {
                return Err(Error::Bounds(format!(
                    "table {} has {} entries; limit is {}",
                    table.index,
                    table.entries.len(),
                    limits.max_table_entries
                )));
            }
            let current = table.entries.len() as u64;
            if current < table.minimum {
                return Err(Error::Invalid(format!(
                    "table {} has {current} entries below its minimum {}",
                    table.index, table.minimum
                )));
            }
            if let Some(maximum) = table.maximum {
                if table.minimum > maximum || current > maximum {
                    return Err(Error::Invalid(format!(
                        "table {} size or minimum exceeds maximum {maximum}",
                        table.index
                    )));
                }
                if maximum > limits.max_table_entries as u64 {
                    return Err(Error::Bounds(format!(
                        "table {} maximum {maximum} exceeds {}",
                        table.index, limits.max_table_entries
                    )));
                }
            }
            if table.minimum > limits.max_table_entries as u64 {
                return Err(Error::Bounds(format!(
                    "table {} minimum {} exceeds {}",
                    table.index, table.minimum, limits.max_table_entries
                )));
            }
            for entry in &table.entries {
                match (table.element_type, entry) {
                    (_, TableEntry::Null)
                    | (TableElementType::FuncRef, TableEntry::FuncRef(_))
                    | (TableElementType::ExternRef, TableEntry::HostHandle(_)) => {}
                    _ => {
                        return Err(Error::Invalid(format!(
                            "table {} entry kind does not match its element type",
                            table.index
                        )))
                    }
                }
                if let TableEntry::HostHandle(id) = entry {
                    validate_text("table host-handle reference", id, limits, false)?;
                }
            }
        }
        Ok(())
    }

    fn validate_data_segments(&self, limits: &Limits) -> Result<()> {
        if self.data_segments.len() > limits.max_data_segments {
            return Err(Error::Bounds(format!(
                "data-segment count {} exceeds {}",
                self.data_segments.len(),
                limits.max_data_segments
            )));
        }
        require_strictly_increasing(
            self.data_segments.iter().map(|segment| segment.index),
            "data segment",
        )?;
        for segment in &self.data_segments {
            if segment.bytes.len() > limits.max_segment_bytes {
                return Err(Error::Bounds(format!(
                    "data segment {} has {} bytes; limit is {}",
                    segment.index,
                    segment.bytes.len(),
                    limits.max_segment_bytes
                )));
            }
            match segment.mode {
                DataSegmentMode::Active
                    if segment.memory_index == Some(self.memory.index)
                        && segment.offset.is_some() => {}
                DataSegmentMode::Passive
                    if segment.memory_index.is_none() && segment.offset.is_none() => {}
                _ => {
                    return Err(Error::Invalid(format!(
                        "data segment {} has inconsistent active/passive metadata",
                        segment.index
                    )))
                }
            }
        }
        Ok(())
    }

    fn validate_handles(&self, limits: &Limits) -> Result<()> {
        if self.handles.len() > limits.max_handles {
            return Err(Error::Bounds(format!(
                "host-handle count {} exceeds {}",
                self.handles.len(),
                limits.max_handles
            )));
        }
        let mut previous: Option<&str> = None;
        for handle in &self.handles {
            validate_text("host-handle id", &handle.id, limits, false)?;
            validate_text("host-handle owner", &handle.owner, limits, false)?;
            validate_text("host-handle kind", &handle.kind, limits, false)?;
            if let Some(previous) = previous {
                if previous >= handle.id.as_str() {
                    return Err(Error::Invalid(
                        "host handles must be sorted by unique id".into(),
                    ));
                }
            }
            previous = Some(&handle.id);
            if handle.state.len() > limits.max_handle_state_bytes {
                return Err(Error::Bounds(format!(
                    "host handle {} has {} state bytes; limit is {}",
                    handle.id,
                    handle.state.len(),
                    limits.max_handle_state_bytes
                )));
            }
        }
        Ok(())
    }

    fn validate_references(&self) -> Result<()> {
        let handles = self
            .handles
            .iter()
            .map(|handle| handle.id.as_str())
            .collect::<BTreeSet<_>>();
        for global in &self.globals {
            if let GlobalValue::ExternRef(Some(id)) = &global.value {
                if !handles.contains(id.as_str()) {
                    return Err(Error::Invalid(format!(
                        "global {} references missing host handle {id}",
                        global.index
                    )));
                }
            }
        }
        for table in &self.tables {
            for entry in &table.entries {
                if let TableEntry::HostHandle(id) = entry {
                    if !handles.contains(id.as_str()) {
                        return Err(Error::Invalid(format!(
                            "table {} references missing host handle {id}",
                            table.index
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

fn validate_text(field: &str, value: &str, limits: &Limits, allow_empty: bool) -> Result<()> {
    if (!allow_empty && value.is_empty()) || value.len() > limits.max_string_bytes {
        return Err(Error::Bounds(format!(
            "{field} must be nonempty and at most {} bytes",
            limits.max_string_bytes
        )));
    }
    Ok(())
}

fn require_strictly_increasing(values: impl Iterator<Item = u32>, label: &str) -> Result<()> {
    let mut previous = None;
    for value in values {
        if previous.is_some_and(|previous| value <= previous) {
            return Err(Error::Invalid(format!(
                "{label} indexes must be unique and sorted in ascending order"
            )));
        }
        previous = Some(value);
    }
    Ok(())
}

struct BoundedCounter {
    written: usize,
    limit: usize,
    exceeded: bool,
}

impl BoundedCounter {
    fn new(limit: usize) -> Self {
        Self {
            written: 0,
            limit,
            exceeded: false,
        }
    }
}

impl Write for BoundedCounter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(next) = self.written.checked_add(bytes.len()) else {
            self.exceeded = true;
            return Err(io::Error::new(io::ErrorKind::InvalidData, "size overflow"));
        };
        if next > self.limit {
            self.exceeded = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "canonical JSON exceeds configured bound",
            ));
        }
        self.written = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
