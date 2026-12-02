use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, RwLock};

const ARRAY_LIMIT: usize = 4096;
const BITMAP_BYTES: usize = 8192;
const PAGE_MAGIC: &[u8; 4] = b"RBIX";
const VERSION: u16 = 1;
const PAGE_HEADER: usize = 16;
const CONTAINER_HEADER: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Container {
    Array(Vec<u16>),
    Bitmap(Box<[u64; 1024]>),
    Runs(Vec<(u16, u16)>),
}

impl Container {
    fn from_sorted(values: &[u16]) -> Self {
        let mut runs: Vec<(u16, u16)> = Vec::new();
        for &value in values {
            match runs.last_mut() {
                Some((_, end)) if end.checked_add(1) == Some(value) => *end = value,
                _ => runs.push((value, value)),
            }
        }
        let array_cost = values.len() * 2;
        let run_cost = runs.len() * 4;
        if run_cost < array_cost && run_cost < BITMAP_BYTES {
            return Self::Runs(runs);
        }
        if values.len() <= ARRAY_LIMIT && array_cost <= BITMAP_BYTES {
            return Self::Array(values.to_vec());
        }
        let mut words = Box::new([0u64; 1024]);
        for &value in values {
            words[usize::from(value) / 64] |= 1u64 << (value % 64);
        }
        Self::Bitmap(words)
    }

    pub fn cardinality(&self) -> u32 {
        match self {
            Self::Array(values) => values.len() as u32,
            Self::Bitmap(words) => words.iter().map(|word| word.count_ones()).sum(),
            Self::Runs(runs) => runs
                .iter()
                .map(|(a, b)| u32::from(*b) - u32::from(*a) + 1)
                .sum(),
        }
    }
    pub fn memory_cost(&self) -> usize {
        match self {
            Self::Array(v) => v.len() * 2,
            Self::Bitmap(_) => BITMAP_BYTES,
            Self::Runs(r) => r.len() * 4,
        }
    }
    fn contains(&self, value: u16) -> bool {
        match self {
            Self::Array(v) => v.binary_search(&value).is_ok(),
            Self::Bitmap(w) => w[usize::from(value) / 64] & (1u64 << (value % 64)) != 0,
            Self::Runs(r) => r
                .binary_search_by(|(start, end)| {
                    if value < *start {
                        std::cmp::Ordering::Greater
                    } else if value > *end {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .is_ok(),
        }
    }
    fn values(&self) -> Vec<u16> {
        match self {
            Self::Array(v) => v.clone(),
            Self::Bitmap(w) => w
                .iter()
                .enumerate()
                .flat_map(|(i, word)| {
                    let mut bits = *word;
                    let mut out = Vec::with_capacity(bits.count_ones() as usize);
                    while bits != 0 {
                        let bit = bits.trailing_zeros() as usize;
                        out.push((i * 64 + bit) as u16);
                        bits &= bits - 1;
                    }
                    out
                })
                .collect(),
            Self::Runs(r) => r.iter().flat_map(|(a, b)| *a..=*b).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BitmapIndex {
    containers: Vec<(u16, Container)>,
    len: u64,
}

impl BitmapIndex {
    pub fn new(values: impl IntoIterator<Item = u32>) -> Self {
        let mut values: Vec<u32> = values.into_iter().collect();
        values.sort_unstable();
        values.dedup();
        let len = values.len() as u64;
        let mut containers = Vec::new();
        let mut cursor = 0;
        while cursor < values.len() {
            let key = (values[cursor] >> 16) as u16;
            let start = cursor;
            while cursor < values.len() && (values[cursor] >> 16) as u16 == key {
                cursor += 1;
            }
            let lows: Vec<u16> = values[start..cursor].iter().map(|v| *v as u16).collect();
            containers.push((key, Container::from_sorted(&lows)));
        }
        Self { containers, len }
    }
    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn container_count(&self) -> usize {
        self.containers.len()
    }
    pub fn memory_cost(&self) -> usize {
        self.containers.iter().map(|(_, c)| c.memory_cost()).sum()
    }
    pub fn contains(&self, value: u32) -> bool {
        let key = (value >> 16) as u16;
        self.containers
            .binary_search_by_key(&key, |(k, _)| *k)
            .is_ok_and(|i| self.containers[i].1.contains(value as u16))
    }
    pub fn to_vec(&self) -> Vec<u32> {
        self.containers
            .iter()
            .flat_map(|(key, c)| {
                c.values()
                    .into_iter()
                    .map(move |v| (u32::from(*key) << 16) | u32::from(v))
            })
            .collect()
    }
    pub fn union(&self, other: &Self) -> Self {
        Self::combine(self, other, Op::Union)
    }
    pub fn intersection(&self, other: &Self) -> Self {
        Self::combine(self, other, Op::Intersection)
    }
    pub fn difference(&self, other: &Self) -> Self {
        Self::combine(self, other, Op::Difference)
    }
    fn combine(a: &Self, b: &Self, op: Op) -> Self {
        let (mut i, mut j) = (0, 0);
        let mut out = Vec::new();
        let mut len = 0u64;
        while i < a.containers.len() || j < b.containers.len() {
            let (key, left, right) = match (a.containers.get(i), b.containers.get(j)) {
                (Some((ka, ca)), Some((kb, cb))) if ka == kb => {
                    i += 1;
                    j += 1;
                    (*ka, Some(ca), Some(cb))
                }
                (Some((ka, ca)), Some((kb, _))) if ka < kb => {
                    i += 1;
                    (*ka, Some(ca), None)
                }
                (Some(_), Some((kb, cb))) => {
                    j += 1;
                    (*kb, None, Some(cb))
                }
                (Some((ka, ca)), None) => {
                    i += 1;
                    (*ka, Some(ca), None)
                }
                (None, Some((kb, cb))) => {
                    j += 1;
                    (*kb, None, Some(cb))
                }
                (None, None) => break,
            };
            let vals = container_combine(left, right, op);
            if !vals.is_empty() {
                len += vals.len() as u64;
                out.push((key, Container::from_sorted(&vals)));
            }
        }
        Self {
            containers: out,
            len,
        }
    }
    pub fn range(&self, start: u32, end_exclusive: u64) -> Self {
        if u64::from(start) >= end_exclusive {
            return Self::new([]);
        }
        Self::new(
            self.to_vec()
                .into_iter()
                .filter(|v| *v >= start && u64::from(*v) < end_exclusive),
        )
    }
    pub fn encode_pages(&self, page_capacity: usize) -> Result<Vec<u8>, CodecError> {
        if page_capacity < PAGE_HEADER + CONTAINER_HEADER + 2 {
            return Err(CodecError::InvalidPageCapacity);
        }
        let mut pages = Vec::new();
        let mut page = Vec::new();
        let mut count = 0u16;
        for (key, container) in &self.containers {
            let payload = encode_container(container);
            let record_len = CONTAINER_HEADER
                .checked_add(payload.len())
                .ok_or(CodecError::LengthOverflow)?;
            if record_len + PAGE_HEADER > page_capacity {
                return Err(CodecError::ContainerTooLarge);
            }
            if PAGE_HEADER + page.len() + record_len > page_capacity {
                pages.push(make_page(std::mem::take(&mut page), count)?);
                count = 0;
            }
            page.extend_from_slice(&key.to_le_bytes());
            page.push(container_kind(container));
            page.push(0);
            page.extend_from_slice(&container.cardinality().to_le_bytes());
            page.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            page.extend_from_slice(&0u32.to_le_bytes());
            page.extend_from_slice(&payload);
            count = count.checked_add(1).ok_or(CodecError::LengthOverflow)?;
        }
        if !page.is_empty() || pages.is_empty() {
            pages.push(make_page(page, count)?);
        }
        let total = pages.iter().try_fold(0usize, |n, p| {
            n.checked_add(p.len()).ok_or(CodecError::LengthOverflow)
        })?;
        let mut output = Vec::with_capacity(total);
        for p in pages {
            output.extend_from_slice(&p);
        }
        Ok(output)
    }
    pub fn decode_pages(data: &[u8], max_bytes: usize) -> Result<Self, CodecError> {
        if data.len() > max_bytes {
            return Err(CodecError::LimitExceeded);
        }
        if data.is_empty() {
            return Err(CodecError::Truncated);
        }
        let mut offset = 0usize;
        let mut all = Vec::new();
        let mut prior_key = None;
        while offset < data.len() {
            let header_end = offset
                .checked_add(PAGE_HEADER)
                .ok_or(CodecError::LengthOverflow)?;
            let header = data.get(offset..header_end).ok_or(CodecError::Truncated)?;
            if &header[..4] != PAGE_MAGIC {
                return Err(CodecError::BadMagic { page: offset / 4 });
            }
            let version = read_u16(&header[4..6]);
            if version != VERSION {
                return Err(CodecError::UnsupportedVersion(version));
            }
            let count = read_u16(&header[6..8]) as usize;
            let payload_len = usize::try_from(read_u32(&header[8..12]))
                .map_err(|_| CodecError::LengthOverflow)?;
            let checksum = read_u32(&header[12..16]);
            let payload_end = header_end
                .checked_add(payload_len)
                .ok_or(CodecError::LengthOverflow)?;
            let payload = data
                .get(header_end..payload_end)
                .ok_or(CodecError::Truncated)?;
            if crc32(payload) != checksum {
                return Err(CodecError::ChecksumMismatch {
                    page: offset / (PAGE_HEADER + 1),
                });
            }
            let mut cursor = 0usize;
            for _ in 0..count {
                let ch_end = cursor
                    .checked_add(CONTAINER_HEADER)
                    .ok_or(CodecError::LengthOverflow)?;
                let ch = payload.get(cursor..ch_end).ok_or(CodecError::Truncated)?;
                let key = read_u16(&ch[..2]);
                if prior_key.is_some_and(|p| key <= p) {
                    return Err(CodecError::NonCanonical);
                }
                prior_key = Some(key);
                let kind = ch[2];
                if ch[3] != 0 {
                    return Err(CodecError::NonCanonical);
                }
                let card = read_u32(&ch[4..8]);
                let body_len = read_u32(&ch[8..12]) as usize;
                if read_u32(&ch[12..16]) != 0 {
                    return Err(CodecError::NonCanonical);
                }
                let body_end = ch_end
                    .checked_add(body_len)
                    .ok_or(CodecError::LengthOverflow)?;
                let body = payload.get(ch_end..body_end).ok_or(CodecError::Truncated)?;
                let c = decode_container(kind, body, card)?;
                all.extend(
                    c.values()
                        .into_iter()
                        .map(|low| (u32::from(key) << 16) | u32::from(low)),
                );
                cursor = body_end;
            }
            if cursor != payload.len() {
                return Err(CodecError::TrailingData);
            }
            offset = payload_end;
        }
        Ok(Self::new(all))
    }
}

#[derive(Clone, Copy)]
enum Op {
    Union,
    Intersection,
    Difference,
}
fn container_combine(a: Option<&Container>, b: Option<&Container>, op: Op) -> Vec<u16> {
    if let (Some(Container::Bitmap(x)), Some(Container::Bitmap(y))) = (a, b) {
        let mut out = Vec::new();
        for i in 0..1024 {
            let word = match op {
                Op::Union => x[i] | y[i],
                Op::Intersection => x[i] & y[i],
                Op::Difference => x[i] & !y[i],
            };
            let mut bits = word;
            while bits != 0 {
                out.push((i * 64 + bits.trailing_zeros() as usize) as u16);
                bits &= bits - 1;
            }
        }
        return out;
    }
    let av = a.map_or_else(Vec::new, Container::values);
    let bv = b.map_or_else(Vec::new, Container::values);
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < av.len() || j < bv.len() {
        match (av.get(i), bv.get(j)) {
            (Some(&x), Some(&y)) if x == y => {
                if matches!(op, Op::Union | Op::Intersection) {
                    out.push(x);
                }
                i += 1;
                j += 1;
            }
            (Some(&x), Some(&y)) if x < y => {
                if matches!(op, Op::Union | Op::Difference) {
                    out.push(x);
                }
                i += 1;
            }
            (Some(_), Some(&y)) => {
                if matches!(op, Op::Union) {
                    out.push(y);
                }
                j += 1;
            }
            (Some(&x), None) => {
                if matches!(op, Op::Union | Op::Difference) {
                    out.push(x);
                }
                i += 1;
            }
            (None, Some(&y)) => {
                if matches!(op, Op::Union) {
                    out.push(y);
                }
                j += 1;
            }
            (None, None) => break,
        }
    }
    out
}

#[derive(Clone)]
pub struct BitmapSnapshot(Arc<BitmapIndex>);
impl BitmapSnapshot {
    pub fn index(&self) -> &BitmapIndex {
        &self.0
    }
}
pub struct MutableBitmapIndex {
    current: RwLock<Arc<BitmapIndex>>,
    max_values: u64,
}
impl MutableBitmapIndex {
    pub fn new(max_values: u64) -> Self {
        Self {
            current: RwLock::new(Arc::new(BitmapIndex::new([]))),
            max_values,
        }
    }
    pub fn snapshot(&self) -> BitmapSnapshot {
        BitmapSnapshot(Arc::clone(
            &self.current.read().expect("bitmap lock poisoned"),
        ))
    }
    pub fn insert(&self, value: u32) -> Result<bool, MutationError> {
        self.update(|values| {
            values.insert(value);
        })
    }
    pub fn remove(&self, value: u32) -> Result<bool, MutationError> {
        self.update(|values| {
            values.remove(&value);
        })
    }
    fn update(&self, mutate: impl FnOnce(&mut BTreeSet<u32>)) -> Result<bool, MutationError> {
        let mut guard = self
            .current
            .write()
            .map_err(|_| MutationError::LockPoisoned)?;
        let mut values: BTreeSet<u32> = guard.to_vec().into_iter().collect();
        let before = values.len();
        mutate(&mut values);
        if values.len() as u64 > self.max_values {
            return Err(MutationError::CapacityExceeded {
                limit: self.max_values,
            });
        }
        if values.len() == before {
            return Ok(false);
        }
        *guard = Arc::new(BitmapIndex::new(values));
        Ok(true)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutationError {
    CapacityExceeded { limit: u64 },
    LockPoisoned,
}
impl fmt::Display for MutationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for MutationError {}

fn container_kind(c: &Container) -> u8 {
    match c {
        Container::Array(_) => 1,
        Container::Bitmap(_) => 2,
        Container::Runs(_) => 3,
    }
}
fn encode_container(c: &Container) -> Vec<u8> {
    let mut o = Vec::new();
    match c {
        Container::Array(v) => {
            for x in v {
                o.extend_from_slice(&x.to_le_bytes());
            }
        }
        Container::Bitmap(w) => {
            for x in w.iter() {
                o.extend_from_slice(&x.to_le_bytes());
            }
        }
        Container::Runs(r) => {
            for (a, b) in r {
                o.extend_from_slice(&a.to_le_bytes());
                o.extend_from_slice(&b.to_le_bytes());
            }
        }
    }
    o
}
fn decode_container(kind: u8, body: &[u8], expected: u32) -> Result<Container, CodecError> {
    let c = match kind {
        1 => {
            if !body.len().is_multiple_of(2) {
                return Err(CodecError::MalformedContainer);
            }
            let v: Vec<u16> = body
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b))
                .collect();
            if v.windows(2).any(|p| p[0] >= p[1]) {
                return Err(CodecError::NonCanonical);
            }
            Container::Array(v)
        }
        2 => {
            if body.len() != BITMAP_BYTES {
                return Err(CodecError::MalformedContainer);
            }
            let mut w = Box::new([0u64; 1024]);
            for (x, b) in w.iter_mut().zip(body.as_chunks::<8>().0) {
                *x = u64::from_le_bytes(*b);
            }
            Container::Bitmap(w)
        }
        3 => {
            if !body.len().is_multiple_of(4) {
                return Err(CodecError::MalformedContainer);
            }
            let r: Vec<(u16, u16)> = body
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| {
                    (
                        u16::from_le_bytes([b[0], b[1]]),
                        u16::from_le_bytes([b[2], b[3]]),
                    )
                })
                .collect();
            if r.iter().any(|(a, b)| a > b)
                || r.windows(2)
                    .any(|p| u32::from(p[0].1) + 1 >= u32::from(p[1].0))
            {
                return Err(CodecError::NonCanonical);
            }
            Container::Runs(r)
        }
        x => return Err(CodecError::UnknownContainer(x)),
    };
    if c.cardinality() != expected {
        return Err(CodecError::CardinalityMismatch);
    }
    Ok(c)
}
fn make_page(payload: Vec<u8>, count: u16) -> Result<Vec<u8>, CodecError> {
    let size = u32::try_from(payload.len()).map_err(|_| CodecError::LengthOverflow)?;
    let mut o = Vec::with_capacity(PAGE_HEADER + payload.len());
    o.extend_from_slice(PAGE_MAGIC);
    o.extend_from_slice(&VERSION.to_le_bytes());
    o.extend_from_slice(&count.to_le_bytes());
    o.extend_from_slice(&size.to_le_bytes());
    o.extend_from_slice(&crc32(&payload).to_le_bytes());
    o.extend_from_slice(&payload);
    Ok(o)
}
fn read_u16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}
fn read_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
fn crc32(b: &[u8]) -> u32 {
    let mut c = !0u32;
    for x in b {
        c ^= u32::from(*x);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(c & 1)));
        }
    }
    !c
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    Truncated,
    BadMagic { page: usize },
    UnsupportedVersion(u16),
    ChecksumMismatch { page: usize },
    LimitExceeded,
    InvalidPageCapacity,
    ContainerTooLarge,
    LengthOverflow,
    MalformedContainer,
    NonCanonical,
    CardinalityMismatch,
    UnknownContainer(u8),
    TrailingData,
}
impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for CodecError {}
pub fn oracle_set(values: impl IntoIterator<Item = u32>) -> BTreeSet<u32> {
    values.into_iter().collect()
}
