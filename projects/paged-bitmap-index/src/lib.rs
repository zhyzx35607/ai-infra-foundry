use std::collections::BTreeSet;
use std::fmt;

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
    pub fn from_sorted(values: &[u16]) -> Self {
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
                .map(|(start, end)| u32::from(*end) - u32::from(*start) + 1)
                .sum(),
        }
    }

    pub fn memory_cost(&self) -> usize {
        match self {
            Self::Array(values) => values.len() * 2,
            Self::Bitmap(_) => BITMAP_BYTES,
            Self::Runs(runs) => runs.len() * 4,
        }
    }

    fn contains(&self, value: u16) -> bool {
        match self {
            Self::Array(values) => values.binary_search(&value).is_ok(),
            Self::Bitmap(words) => words[usize::from(value) / 64] & (1u64 << (value % 64)) != 0,
            Self::Runs(runs) => runs
                .binary_search_by(|(start, end)| {
                    if value < *start { std::cmp::Ordering::Greater }
                    else if value > *end { std::cmp::Ordering::Less }
                    else { std::cmp::Ordering::Equal }
                })
                .is_ok(),
        }
    }

    fn values(&self) -> Vec<u16> {
        match self {
            Self::Array(values) => values.clone(),
            Self::Bitmap(words) => words.iter().enumerate().flat_map(|(wi, word)| {
                let mut bits = *word;
                let mut found = Vec::with_capacity(bits.count_ones() as usize);
                while bits != 0 {
                    let bit = bits.trailing_zeros() as usize;
                    found.push((wi * 64 + bit) as u16);
                    bits &= bits - 1;
                }
                found
            }).collect(),
            Self::Runs(runs) => runs.iter().flat_map(|(start, end)| *start..=*end).collect(),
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
        let mut containers = Vec::new();
        let mut cursor = 0;
        while cursor < values.len() {
            let key = (values[cursor] >> 16) as u16;
            let mut lows = Vec::new();
            while cursor < values.len() && (values[cursor] >> 16) as u16 == key {
                lows.push(values[cursor] as u16);
                cursor += 1;
            }
            containers.push((key, Container::from_sorted(&lows)));
        }
        Self { containers, len: values.len() as u64 }
    }

    pub fn len(&self) -> u64 { self.len }
    pub fn is_empty(&self) -> bool { self.len == 0 }
    pub fn container_count(&self) -> usize { self.containers.len() }
    pub fn memory_cost(&self) -> usize { self.containers.iter().map(|(_, c)| c.memory_cost()).sum() }

    pub fn contains(&self, value: u32) -> bool {
        let key = (value >> 16) as u16;
        self.containers.binary_search_by_key(&key, |(k, _)| *k)
            .is_ok_and(|i| self.containers[i].1.contains(value as u16))
    }

    pub fn to_vec(&self) -> Vec<u32> {
        self.containers.iter().flat_map(|(key, container)| {
            container.values().into_iter().map(move |low| (u32::from(*key) << 16) | u32::from(low))
        }).collect()
    }

    pub fn union(&self, other: &Self) -> Self { Self::new(merge(self, other, |a, b| a || b)) }
    pub fn intersection(&self, other: &Self) -> Self { Self::new(merge(self, other, |a, b| a && b)) }
    pub fn difference(&self, other: &Self) -> Self { Self::new(merge(self, other, |a, b| a && !b)) }

    pub fn range(&self, start: u32, end_exclusive: u64) -> Self {
        if u64::from(start) >= end_exclusive { return Self::new([]); }
        Self::new(self.to_vec().into_iter().filter(|v| *v >= start && u64::from(*v) < end_exclusive))
    }

    pub fn encode_pages(&self, page_capacity: usize) -> Result<Vec<u8>, CodecError> {
        if page_capacity < PAGE_HEADER + CONTAINER_HEADER + 2 { return Err(CodecError::InvalidPageCapacity); }
        let mut pages = Vec::<Vec<u8>>::new();
        let mut page = Vec::new();
        let mut count = 0u16;
        for (key, container) in &self.containers {
            let payload = encode_container(container);
            let record_len = CONTAINER_HEADER.checked_add(payload.len()).ok_or(CodecError::LengthOverflow)?;
            if record_len + PAGE_HEADER > page_capacity { return Err(CodecError::ContainerTooLarge); }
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
        if !page.is_empty() || pages.is_empty() { pages.push(make_page(page, count)?); }
        let mut output = Vec::new();
        for page in pages { output.extend_from_slice(&page); }
        Ok(output)
    }

    pub fn decode_pages(data: &[u8], max_bytes: usize) -> Result<Self, CodecError> {
        if data.len() > max_bytes { return Err(CodecError::LimitExceeded); }
        if data.is_empty() { return Err(CodecError::Truncated); }
        let mut offset = 0usize;
        let mut all = Vec::new();
        let mut prior_key = None;
        while offset < data.len() {
            let header_end = offset.checked_add(PAGE_HEADER).ok_or(CodecError::LengthOverflow)?;
            let header = data.get(offset..header_end).ok_or(CodecError::Truncated)?;
            if &header[..4] != PAGE_MAGIC { return Err(CodecError::BadMagic { page: offset / 4 }); }
            let version = read_u16(&header[4..6]);
            if version != VERSION { return Err(CodecError::UnsupportedVersion(version)); }
            let count = read_u16(&header[6..8]) as usize;
            let payload_len = read_u32(&header[8..12]) as usize;
            let checksum = read_u32(&header[12..16]);
            let payload_end = header_end.checked_add(payload_len).ok_or(CodecError::LengthOverflow)?;
            let payload = data.get(header_end..payload_end).ok_or(CodecError::Truncated)?;
            if crc32(payload) != checksum { return Err(CodecError::ChecksumMismatch { page: offset / (PAGE_HEADER + 1) }); }
            let mut cursor: usize = 0;
            for _ in 0..count {
                let ch_end = cursor.checked_add(CONTAINER_HEADER).ok_or(CodecError::LengthOverflow)?;
                let ch = payload.get(cursor..ch_end).ok_or(CodecError::Truncated)?;
                let key = read_u16(&ch[..2]);
                if prior_key.is_some_and(|previous| key <= previous) { return Err(CodecError::NonCanonical); }
                prior_key = Some(key);
                let kind = ch[2];
                if ch[3] != 0 { return Err(CodecError::NonCanonical); }
                let cardinality = read_u32(&ch[4..8]);
                let body_len = read_u32(&ch[8..12]) as usize;
                if read_u32(&ch[12..16]) != 0 { return Err(CodecError::NonCanonical); }
                let body_end = ch_end.checked_add(body_len).ok_or(CodecError::LengthOverflow)?;
                let body = payload.get(ch_end..body_end).ok_or(CodecError::Truncated)?;
                let container = decode_container(kind, body, cardinality)?;
                all.extend(container.values().into_iter().map(|low| (u32::from(key) << 16) | u32::from(low)));
                cursor = body_end;
            }
            if cursor != payload.len() { return Err(CodecError::TrailingData); }
            offset = payload_end;
        }
        Ok(Self::new(all))
    }
}

fn merge(a: &BitmapIndex, b: &BitmapIndex, predicate: impl Fn(bool, bool) -> bool) -> Vec<u32> {
    let left = a.to_vec();
    let right = b.to_vec();
    let mut i = 0;
    let mut j = 0;
    let mut out = Vec::new();
    while i < left.len() || j < right.len() {
        let value = match (left.get(i), right.get(j)) {
            (Some(&x), Some(&y)) if x == y => { i += 1; j += 1; x }
            (Some(&x), Some(&y)) if x < y => { i += 1; x }
            (Some(_), Some(&y)) => { j += 1; y }
            (Some(&x), None) => { i += 1; x }
            (None, Some(&y)) => { j += 1; y }
            (None, None) => break,
        };
        let in_a = a.contains(value);
        let in_b = b.contains(value);
        if predicate(in_a, in_b) { out.push(value); }
    }
    out
}

fn container_kind(c: &Container) -> u8 { match c { Container::Array(_) => 1, Container::Bitmap(_) => 2, Container::Runs(_) => 3 } }
fn encode_container(c: &Container) -> Vec<u8> {
    let mut out = Vec::new();
    match c {
        Container::Array(values) => for value in values { out.extend_from_slice(&value.to_le_bytes()); },
        Container::Bitmap(words) => for word in words.iter() { out.extend_from_slice(&word.to_le_bytes()); },
        Container::Runs(runs) => for (start, end) in runs { out.extend_from_slice(&start.to_le_bytes()); out.extend_from_slice(&end.to_le_bytes()); },
    }
    out
}

fn decode_container(kind: u8, body: &[u8], expected_cardinality: u32) -> Result<Container, CodecError> {
    let c = match kind {
        1 => {
            if !body.len().is_multiple_of(2) { return Err(CodecError::MalformedContainer); }
            let values: Vec<u16> = body.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
            if values.windows(2).any(|pair| pair[0] >= pair[1]) { return Err(CodecError::NonCanonical); }
            Container::Array(values)
        }
        2 => {
            if body.len() != BITMAP_BYTES { return Err(CodecError::MalformedContainer); }
            let mut words = Box::new([0u64; 1024]);
            for (word, bytes) in words.iter_mut().zip(body.as_chunks::<8>().0) { *word = u64::from_le_bytes(*bytes); }
            Container::Bitmap(words)
        }
        3 => {
            if !body.len().is_multiple_of(4) { return Err(CodecError::MalformedContainer); }
            let runs: Vec<(u16, u16)> = body.as_chunks::<4>().0.iter().map(|b| (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]))).collect();
            if runs.iter().any(|(start, end)| start > end) || runs.windows(2).any(|p| u32::from(p[0].1) + 1 >= u32::from(p[1].0)) { return Err(CodecError::NonCanonical); }
            Container::Runs(runs)
        }
        other => return Err(CodecError::UnknownContainer(other)),
    };
    if c.cardinality() != expected_cardinality { return Err(CodecError::CardinalityMismatch); }
    Ok(c)
}

fn make_page(payload: Vec<u8>, count: u16) -> Result<Vec<u8>, CodecError> {
    let payload_len = u32::try_from(payload.len()).map_err(|_| CodecError::LengthOverflow)?;
    let mut out = Vec::with_capacity(PAGE_HEADER + payload.len());
    out.extend_from_slice(PAGE_MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());
    out.extend_from_slice(&crc32(&payload).to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

fn read_u16(bytes: &[u8]) -> u16 { u16::from_le_bytes([bytes[0], bytes[1]]) }
fn read_u32(bytes: &[u8]) -> u32 { u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) }
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 { crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1))); }
    }
    !crc
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError { Truncated, BadMagic { page: usize }, UnsupportedVersion(u16), ChecksumMismatch { page: usize }, LimitExceeded, InvalidPageCapacity, ContainerTooLarge, LengthOverflow, MalformedContainer, NonCanonical, CardinalityMismatch, UnknownContainer(u8), TrailingData }
impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for CodecError {}

pub fn oracle_set(values: impl IntoIterator<Item = u32>) -> BTreeSet<u32> { values.into_iter().collect() }
