use crc32fast::Hasher;
use memmap2::{Mmap, MmapOptions};
use std::error::Error as StdError;
use std::fmt;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAGIC: &[u8; 4] = b"MFST";
const VERSION: u16 = 1;
const HEADER_LEN: usize = 80;
const STATE_LEN: u64 = 24;
const ARC_LEN: u64 = 16;
const CHECKSUM_OFFSET: usize = 72;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Invalid(String),
    OutputOverflow,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::Invalid(reason) => write!(f, "invalid FST artifact: {reason}"),
            Self::OutputOverflow => write!(f, "output accumulation overflow"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Invalid(_) | Self::OutputOverflow => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    pub states: u64,
    pub arcs: u64,
    pub keys: u64,
    pub artifact_bytes: u64,
}

#[derive(Clone, Copy)]
struct Metadata {
    state_count: u64,
    arc_count: u64,
    root: u32,
    root_output: u64,
    key_count: u64,
    states_offset: u64,
    arcs_offset: u64,
    total_len: u64,
}

enum Storage {
    Mapped(Mmap),
    Owned(Vec<u8>),
}

impl Storage {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Mapped(map) => map,
            Self::Owned(bytes) => bytes,
        }
    }
}

/// A validated, memory-mapped minimal FST artifact.
///
/// Opening validates the complete file before any lookup or enumeration can
/// follow an offset from it. The mapped representation itself is not copied
/// into a heap dictionary.
pub struct MappedFst {
    storage: Storage,
    metadata: Metadata,
}

impl MappedFst {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let file = File::open(path)?;
        if file.metadata()?.len() < HEADER_LEN as u64 {
            return Err(Error::Invalid("file is shorter than the header".into()));
        }
        // SAFETY: the file is only read through the mapping, held open by the
        // mapping, and every mapped byte is validated before traversal.
        let map = unsafe { MmapOptions::new().map(&file)? };
        let metadata = validate_bytes(&map)?;
        Ok(Self {
            storage: Storage::Mapped(map),
            metadata,
        })
    }

    /// Validate an in-memory artifact. This is useful for verification tools
    /// that deliberately mutate bytes to exercise rejection paths.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
        let metadata = validate_bytes(&bytes)?;
        Ok(Self {
            storage: Storage::Owned(bytes),
            metadata,
        })
    }

    pub fn stats(&self) -> Stats {
        Stats {
            states: self.metadata.state_count,
            arcs: self.metadata.arc_count,
            keys: self.metadata.key_count,
            artifact_bytes: self.metadata.total_len,
        }
    }

    pub fn lookup(&self, key: &[u8]) -> Result<Option<u64>, Error> {
        let mut state = self.metadata.root;
        let mut output = self.metadata.root_output;
        for &label in key {
            let Some(arc) = self.find_arc(state, label) else {
                return Ok(None);
            };
            output = output
                .checked_add(arc.output)
                .ok_or(Error::OutputOverflow)?;
            state = arc.target;
        }
        let state_view = self.state(state);
        match state_view.final_output {
            Some(final_output) => Ok(Some(
                output
                    .checked_add(final_output)
                    .ok_or(Error::OutputOverflow)?,
            )),
            None => Ok(None),
        }
    }

    pub fn entries(&self) -> Entries<'_> {
        Entries::new(
            self,
            self.metadata.root,
            Vec::new(),
            self.metadata.root_output,
        )
    }

    /// Return up to `limit` entries beginning with `prefix`, strictly after
    /// `after` when a resume key is supplied. The resume key is inclusive in
    /// the prior page, so callers can persist its final key directly.
    pub fn prefix_page(
        &self,
        prefix: &[u8],
        after: Option<&[u8]>,
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, u64)>, Error> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut state = self.metadata.root;
        let mut output = self.metadata.root_output;
        for &label in prefix {
            let Some(arc) = self.find_arc(state, label) else {
                return Ok(Vec::new());
            };
            output = output
                .checked_add(arc.output)
                .ok_or(Error::OutputOverflow)?;
            state = arc.target;
        }

        let mut entries = Entries::new(self, state, prefix.to_vec(), output);
        let mut page = Vec::with_capacity(limit.min(1024));
        for entry in &mut entries {
            if after.is_some_and(|resume| entry.0.as_slice() <= resume) {
                continue;
            }
            page.push(entry);
            if page.len() == limit {
                break;
            }
        }
        Ok(page)
    }

    fn state(&self, state_id: u32) -> StateView {
        let bytes = self.storage.as_slice();
        let offset = (self.metadata.states_offset + u64::from(state_id) * STATE_LEN) as usize;
        let record = &bytes[offset..offset + STATE_LEN as usize];
        let arc_start = read_u64(record, 0);
        let arc_count = read_u32(record, 8);
        let final_output = (record[12] & 1 != 0).then(|| read_u64(record, 16));
        StateView {
            arc_start,
            arc_count,
            final_output,
        }
    }

    fn arc(&self, arc_index: u64) -> ArcView {
        let offset = (self.metadata.arcs_offset + arc_index * ARC_LEN) as usize;
        let record = &self.storage.as_slice()[offset..offset + ARC_LEN as usize];
        ArcView {
            label: record[0],
            target: read_u32(record, 4),
            output: read_u64(record, 8),
        }
    }

    fn find_arc(&self, state_id: u32, label: u8) -> Option<ArcView> {
        let state = self.state(state_id);
        let mut low = 0_u32;
        let mut high = state.arc_count;
        while low < high {
            let mid = low + (high - low) / 2;
            let arc = self.arc(state.arc_start + u64::from(mid));
            match arc.label.cmp(&label) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => return Some(arc),
            }
        }
        None
    }
}

#[derive(Clone, Copy)]
struct StateView {
    arc_start: u64,
    arc_count: u32,
    final_output: Option<u64>,
}

#[derive(Clone, Copy)]
struct ArcView {
    label: u8,
    target: u32,
    output: u64,
}

struct Frame {
    state: u32,
    next_arc: u32,
    base_output: u64,
    terminal_checked: bool,
}

/// Lexicographic depth-first traversal over the mapped FST.
pub struct Entries<'a> {
    fst: &'a MappedFst,
    path: Vec<u8>,
    stack: Vec<Frame>,
}

impl<'a> Entries<'a> {
    fn new(fst: &'a MappedFst, root: u32, path: Vec<u8>, base_output: u64) -> Self {
        Self {
            fst,
            path,
            stack: vec![Frame {
                state: root,
                next_arc: 0,
                base_output,
                terminal_checked: false,
            }],
        }
    }
}

impl Iterator for Entries<'_> {
    type Item = (Vec<u8>, u64);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let frame = self.stack.last_mut()?;
            let view = self.fst.state(frame.state);
            if !frame.terminal_checked {
                frame.terminal_checked = true;
                if let Some(final_output) = view.final_output {
                    let value = frame
                        .base_output
                        .checked_add(final_output)
                        .expect("validated FST output arithmetic");
                    return Some((self.path.clone(), value));
                }
            }
            if frame.next_arc < view.arc_count {
                let arc = self.fst.arc(view.arc_start + u64::from(frame.next_arc));
                frame.next_arc += 1;
                let base_output = frame
                    .base_output
                    .checked_add(arc.output)
                    .expect("validated FST output arithmetic");
                self.path.push(arc.label);
                self.stack.push(Frame {
                    state: arc.target,
                    next_arc: 0,
                    base_output,
                    terminal_checked: false,
                });
                continue;
            }
            self.stack.pop();
            if !self.stack.is_empty() {
                self.path.pop();
            }
        }
    }
}

/// Serialize a finalized transducer into the version-1 fixed-width format.
pub fn write_artifact(path: impl AsRef<Path>, data: &crate::FstData) -> Result<(), Error> {
    let state_count =
        u64::try_from(data.states.len()).map_err(|_| Error::Invalid("too many states".into()))?;
    if state_count == 0 || data.root as u64 >= state_count {
        return Err(Error::Invalid("root state is out of range".into()));
    }
    let mut arc_count = 0_u64;
    for state in &data.states {
        if state.arcs.len() > 256 {
            return Err(Error::Invalid("a state has more than 256 arcs".into()));
        }
        arc_count = arc_count
            .checked_add(state.arcs.len() as u64)
            .ok_or_else(|| Error::Invalid("arc count overflow".into()))?;
    }
    let states_offset = HEADER_LEN as u64;
    let arcs_offset = states_offset
        .checked_add(
            state_count
                .checked_mul(STATE_LEN)
                .ok_or_else(|| Error::Invalid("state section size overflow".into()))?,
        )
        .ok_or_else(|| Error::Invalid("arc section offset overflow".into()))?;
    let total_len = arcs_offset
        .checked_add(
            arc_count
                .checked_mul(ARC_LEN)
                .ok_or_else(|| Error::Invalid("arc section size overflow".into()))?,
        )
        .ok_or_else(|| Error::Invalid("artifact size overflow".into()))?;
    let capacity = usize::try_from(total_len)
        .map_err(|_| Error::Invalid("artifact does not fit this platform".into()))?;
    let mut bytes = vec![0_u8; capacity];

    bytes[0..4].copy_from_slice(MAGIC);
    put_u16(&mut bytes, 4, VERSION);
    put_u16(&mut bytes, 6, HEADER_LEN as u16);
    put_u64(&mut bytes, 8, state_count);
    put_u64(&mut bytes, 16, arc_count);
    put_u32(&mut bytes, 24, data.root);
    put_u64(&mut bytes, 32, data.root_output);
    put_u64(&mut bytes, 40, data.key_count);
    put_u64(&mut bytes, 48, states_offset);
    put_u64(&mut bytes, 56, arcs_offset);
    put_u64(&mut bytes, 64, total_len);

    let mut next_arc = 0_u64;
    for (state_id, state) in data.states.iter().enumerate() {
        let record_offset = HEADER_LEN + state_id * STATE_LEN as usize;
        put_u64(&mut bytes, record_offset, next_arc);
        put_u32(
            &mut bytes,
            record_offset + 8,
            u32::try_from(state.arcs.len())
                .map_err(|_| Error::Invalid("state arc count is too large".into()))?,
        );
        if let Some(final_output) = state.final_output {
            bytes[record_offset + 12] = 1;
            put_u64(&mut bytes, record_offset + 16, final_output);
        }
        for arc in &state.arcs {
            let arc_offset = usize::try_from(arcs_offset + next_arc * ARC_LEN)
                .map_err(|_| Error::Invalid("arc offset does not fit this platform".into()))?;
            bytes[arc_offset] = arc.label;
            put_u32(&mut bytes, arc_offset + 4, arc.target);
            put_u64(&mut bytes, arc_offset + 8, arc.output);
            next_arc += 1;
        }
    }

    let checksum = checksum(&bytes);
    put_u32(&mut bytes, CHECKSUM_OFFSET, checksum);
    // The reader's full validation is also applied to builder output so an
    // invalid internal graph cannot be published as an artifact.
    validate_bytes(&bytes)?;
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

fn validate_bytes(bytes: &[u8]) -> Result<Metadata, Error> {
    if bytes.len() < HEADER_LEN {
        return invalid("file is shorter than the header");
    }
    if &bytes[0..4] != MAGIC {
        return invalid("bad magic");
    }
    if read_u16(bytes, 4) != VERSION {
        return invalid("unsupported format version");
    }
    if read_u16(bytes, 6) as usize != HEADER_LEN {
        return invalid("unexpected header length");
    }
    if read_u32(bytes, 28) != 0 || read_u32(bytes, 76) != 0 {
        return invalid("reserved header fields must be zero");
    }

    let state_count = read_u64(bytes, 8);
    let arc_count = read_u64(bytes, 16);
    let root = read_u32(bytes, 24);
    let root_output = read_u64(bytes, 32);
    let key_count = read_u64(bytes, 40);
    let states_offset = read_u64(bytes, 48);
    let arcs_offset = read_u64(bytes, 56);
    let total_len = read_u64(bytes, 64);

    if state_count == 0 || u64::from(root) >= state_count {
        return invalid("state count or root state is out of range");
    }
    if states_offset != HEADER_LEN as u64 {
        return invalid("unexpected state section offset");
    }
    let expected_arcs_offset = states_offset
        .checked_add(
            state_count
                .checked_mul(STATE_LEN)
                .ok_or_else(|| Error::Invalid("state section size overflow".into()))?,
        )
        .ok_or_else(|| Error::Invalid("arc section offset overflow".into()))?;
    if arcs_offset != expected_arcs_offset {
        return invalid("arc section offset does not follow the state section");
    }
    let expected_total = arcs_offset
        .checked_add(
            arc_count
                .checked_mul(ARC_LEN)
                .ok_or_else(|| Error::Invalid("arc section size overflow".into()))?,
        )
        .ok_or_else(|| Error::Invalid("artifact size overflow".into()))?;
    if total_len != expected_total || total_len != bytes.len() as u64 {
        return invalid("section lengths do not match the artifact size");
    }
    if read_u32(bytes, CHECKSUM_OFFSET) != checksum(bytes) {
        return invalid("checksum mismatch");
    }

    let state_count_usize = usize::try_from(state_count)
        .map_err(|_| Error::Invalid("state count does not fit this platform".into()))?;
    let mut path_counts = Vec::with_capacity(state_count_usize);
    let mut max_outputs: Vec<Option<u64>> = Vec::with_capacity(state_count_usize);
    let mut expected_arc_start = 0_u64;
    for state_id in 0..state_count {
        let offset = usize::try_from(states_offset + state_id * STATE_LEN)
            .map_err(|_| Error::Invalid("state offset does not fit this platform".into()))?;
        let record = &bytes[offset..offset + STATE_LEN as usize];
        let arc_start = read_u64(record, 0);
        let state_arc_count = read_u32(record, 8);
        let flags = record[12];
        let final_output_raw = read_u64(record, 16);
        if flags & !1 != 0 || record[13..16].iter().any(|&byte| byte != 0) {
            return invalid("invalid state flags or reserved bytes");
        }
        let is_final = flags & 1 != 0;
        if !is_final && final_output_raw != 0 {
            return invalid("non-final state has a final output");
        }
        if arc_start != expected_arc_start {
            return invalid("state arc ranges are not contiguous");
        }
        expected_arc_start = arc_start
            .checked_add(u64::from(state_arc_count))
            .ok_or_else(|| Error::Invalid("state arc range overflow".into()))?;
        if expected_arc_start > arc_count {
            return invalid("state arc range exceeds the arc section");
        }
        let mut previous_label = None;
        let mut count = u64::from(is_final);
        let mut max_output = is_final.then_some(final_output_raw);
        for relative_index in 0..state_arc_count {
            let index = arc_start + u64::from(relative_index);
            let arc_offset = usize::try_from(arcs_offset + index * ARC_LEN)
                .map_err(|_| Error::Invalid("arc offset does not fit this platform".into()))?;
            let arc = &bytes[arc_offset..arc_offset + ARC_LEN as usize];
            let label = arc[0];
            if arc[1..4].iter().any(|&byte| byte != 0) {
                return invalid("arc reserved bytes must be zero");
            }
            if previous_label.is_some_and(|previous| previous >= label) {
                return invalid("state arcs are not strictly sorted by label");
            }
            previous_label = Some(label);
            let target = read_u32(arc, 4);
            if u64::from(target) >= state_id {
                return invalid("arc target is not an earlier state");
            }
            let child_count = path_counts[target as usize];
            if child_count == 0 {
                return invalid("arc leads to a state with no accepted keys");
            }
            count = count
                .checked_add(child_count)
                .ok_or_else(|| Error::Invalid("accepted key count overflows u64".into()))?;
            if let Some(child_max) = max_outputs[target as usize] {
                let candidate = read_u64(arc, 8)
                    .checked_add(child_max)
                    .ok_or_else(|| Error::Invalid("output path overflows u64".into()))?;
                max_output = Some(max_output.map_or(candidate, |current| current.max(candidate)));
            }
        }
        path_counts.push(count);
        max_outputs.push(max_output);
    }
    if expected_arc_start != arc_count {
        return invalid("arc section contains unreferenced bytes");
    }
    let canonical_empty = state_count == 1 && root == 0 && path_counts[0] == 0;
    if !canonical_empty && path_counts.contains(&0) {
        return invalid("artifact contains a state with no accepted keys");
    }
    let mut reachable = vec![false; state_count_usize];
    let mut pending = vec![root];
    while let Some(state_id) = pending.pop() {
        let index = state_id as usize;
        if reachable[index] {
            continue;
        }
        reachable[index] = true;
        let offset = usize::try_from(states_offset + u64::from(state_id) * STATE_LEN)
            .map_err(|_| Error::Invalid("state offset does not fit this platform".into()))?;
        let record = &bytes[offset..offset + STATE_LEN as usize];
        let arc_start = read_u64(record, 0);
        let state_arc_count = read_u32(record, 8);
        for relative_index in 0..state_arc_count {
            let arc_offset =
                usize::try_from(arcs_offset + (arc_start + u64::from(relative_index)) * ARC_LEN)
                    .map_err(|_| Error::Invalid("arc offset does not fit this platform".into()))?;
            pending.push(read_u32(bytes, arc_offset + 4));
        }
    }
    if reachable.iter().any(|&is_reachable| !is_reachable) {
        return invalid("artifact contains an unreachable state");
    }
    if path_counts[root as usize] != key_count {
        return invalid("declared key count does not match the transducer");
    }
    if key_count == 0 {
        if root_output != 0 {
            return invalid("empty transducer has nonzero root output");
        }
    } else {
        let Some(max_output) = max_outputs[root as usize] else {
            return invalid("nonempty root has no accepted output path");
        };
        if root_output.checked_add(max_output).is_none() {
            return invalid("root output causes an output path to overflow u64");
        }
    }

    Ok(Metadata {
        state_count,
        arc_count,
        root,
        root_output,
        key_count,
        states_offset,
        arcs_offset,
        total_len,
    })
}

fn checksum(bytes: &[u8]) -> u32 {
    let mut hasher = Hasher::new();
    hasher.update(&bytes[..CHECKSUM_OFFSET]);
    hasher.update(&[0; 4]);
    hasher.update(&bytes[CHECKSUM_OFFSET + 4..]);
    hasher.finalize()
}

fn invalid<T>(reason: &str) -> Result<T, Error> {
    Err(Error::Invalid(reason.into()))
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(
        bytes[offset..offset + 2]
            .try_into()
            .expect("validated range"),
    )
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("validated range"),
    )
}

fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("validated range"),
    )
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
