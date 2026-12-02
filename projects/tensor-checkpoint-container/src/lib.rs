//! A footer-indexed, little-endian container for named tensor byte streams.
//!
//! Payloads are copied in bounded chunks. The index is sorted by UTF-8 name,
//! making its serialization independent of insertion order.

use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom, Write};

const MAGIC: &[u8; 8] = b"TENSOR01";
const INDEX_MAGIC: &[u8; 8] = b"TIDX0001";
const FOOTER_MAGIC: &[u8; 8] = b"TEND0001";
const HEADER_LEN: u64 = 12;
const FOOTER_LEN: u64 = 28;

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_records: u32,
    pub max_name_bytes: usize,
    pub max_dtype_bytes: usize,
    pub max_rank: usize,
    pub max_index_bytes: u64,
    pub max_tensor_bytes: u64,
    pub max_file_bytes: u64,
    pub chunk_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_records: 1_000_000,
            max_name_bytes: 4096,
            max_dtype_bytes: 64,
            max_rank: 64,
            max_index_bytes: 256 * 1024 * 1024,
            max_tensor_bytes: 1 << 40,
            max_file_bytes: 1 << 42,
            chunk_bytes: 64 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub offset: u64,
    pub len: u64,
    pub checksum: u32,
}

pub struct Writer<W> {
    output: W,
    limits: Limits,
    entries: Vec<Entry>,
    names: HashSet<String>,
    offset: u64,
    finished: bool,
}

impl<W: Write> Writer<W> {
    pub fn new(mut output: W, limits: Limits) -> io::Result<Self> {
        if limits.chunk_bytes == 0 {
            return Err(invalid("chunk size must be nonzero"));
        }
        output.write_all(MAGIC)?;
        output.write_all(&1u16.to_le_bytes())?;
        output.write_all(&0u16.to_le_bytes())?;
        Ok(Self {
            output,
            limits,
            entries: Vec::new(),
            names: HashSet::new(),
            offset: HEADER_LEN,
            finished: false,
        })
    }

    pub fn add_tensor<R: Read>(
        &mut self,
        name: &str,
        dtype: &str,
        shape: &[u64],
        len: u64,
        mut input: R,
    ) -> io::Result<()> {
        if self.finished {
            return Err(invalid("writer is already finalized"));
        }
        validate_metadata(name, dtype, shape, len, &self.limits)?;
        if self.names.contains(name) {
            return Err(invalid("tensor names must be unique"));
        }
        if self.entries.len() >= self.limits.max_records as usize {
            return Err(invalid("record limit exceeded"));
        }
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| invalid("payload offset overflow"))?;
        if end > self.limits.max_file_bytes {
            return Err(invalid("file size limit exceeded"));
        }

        let start = self.offset;
        let mut remaining = len;
        let mut checksum = Crc32c::new();
        let mut buffer = vec![0u8; self.limits.chunk_bytes];
        while remaining > 0 {
            let count = remaining.min(buffer.len() as u64) as usize;
            input.read_exact(&mut buffer[..count])?;
            self.output.write_all(&buffer[..count])?;
            checksum.update(&buffer[..count]);
            remaining -= count as u64;
        }
        self.offset = end;
        self.names.insert(name.to_owned());
        self.entries.push(Entry {
            name: name.to_owned(),
            dtype: dtype.to_owned(),
            shape: shape.to_vec(),
            offset: start,
            len,
            checksum: checksum.finish(),
        });
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<W> {
        let mut ordered = self.entries.clone();
        ordered.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
        let index_size = encoded_index_len(&ordered)?;
        if index_size > self.limits.max_index_bytes {
            return Err(invalid("index size limit exceeded"));
        }
        let index_offset = self.offset;
        let footer_start = index_offset
            .checked_add(index_size)
            .ok_or_else(|| invalid("index offset overflow"))?;
        let total = footer_start
            .checked_add(FOOTER_LEN)
            .ok_or_else(|| invalid("file size overflow"))?;
        if total > self.limits.max_file_bytes {
            return Err(invalid("file size limit exceeded"));
        }
        let index_capacity =
            usize::try_from(index_size).map_err(|_| invalid("index exceeds addressable memory"))?;
        let index = encode_index(&ordered, index_capacity)?;
        self.output.write_all(&index)?;
        self.output.write_all(FOOTER_MAGIC)?;
        self.output.write_all(&index_offset.to_le_bytes())?;
        self.output.write_all(&(index.len() as u64).to_le_bytes())?;
        self.output.write_all(&crc32c(&index).to_le_bytes())?;
        self.finished = true;
        Ok(self.output)
    }
}

pub struct Reader<R> {
    input: R,
    limits: Limits,
    entries: Vec<Entry>,
    data_end: u64,
}

impl<R: Read + Seek> Reader<R> {
    pub fn open(mut input: R, limits: Limits) -> io::Result<Self> {
        if limits.chunk_bytes == 0 {
            return Err(invalid("chunk size must be nonzero"));
        }
        let file_len = input.seek(SeekFrom::End(0))?;
        if file_len > limits.max_file_bytes {
            return Err(invalid("file size limit exceeded"));
        }
        if file_len < HEADER_LEN + FOOTER_LEN {
            return Err(eof("container is truncated"));
        }
        input.seek(SeekFrom::Start(0))?;
        let mut header = [0u8; HEADER_LEN as usize];
        input.read_exact(&mut header)?;
        if &header[..8] != MAGIC
            || u16::from_le_bytes([header[8], header[9]]) != 1
            || header[10..12] != [0, 0]
        {
            return Err(invalid("invalid header or unsupported version"));
        }

        input.seek(SeekFrom::End(-(FOOTER_LEN as i64)))?;
        let mut footer = [0u8; FOOTER_LEN as usize];
        input.read_exact(&mut footer)?;
        if &footer[..8] != FOOTER_MAGIC {
            return Err(invalid("invalid footer"));
        }
        let index_offset = read_u64(&footer[8..16]);
        let index_len = read_u64(&footer[16..24]);
        let index_checksum = read_u32(&footer[24..28]);
        let index_end = index_offset
            .checked_add(index_len)
            .ok_or_else(|| invalid("index range overflow"))?;
        let data_start = HEADER_LEN;
        let footer_start = file_len - FOOTER_LEN;
        if index_offset < data_start
            || index_end != footer_start
            || index_len > limits.max_index_bytes
            || index_len > usize::MAX as u64
        {
            return Err(invalid("invalid or oversized index range"));
        }
        input.seek(SeekFrom::Start(index_offset))?;
        let mut index = vec![0u8; index_len as usize];
        input.read_exact(&mut index)?;
        if crc32c(&index) != index_checksum {
            return Err(invalid("index checksum mismatch"));
        }
        let entries = decode_index(&index, &limits, index_offset)?;
        validate_entries(&entries, data_start, index_offset, &limits)?;
        Ok(Self {
            input,
            limits,
            entries,
            data_end: index_offset,
        })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn verify(&mut self, name: Option<&str>) -> io::Result<()> {
        let selected: Vec<Entry> = match name {
            Some(wanted) => vec![self.entry(wanted)?.clone()],
            None => self.entries.clone(),
        };
        for entry in selected {
            self.stream_checked(&entry, 0, entry.len, &mut io::sink())?;
        }
        Ok(())
    }

    pub fn extract_to<W: Write>(&mut self, name: &str, output: &mut W) -> io::Result<()> {
        let entry = self.entry(name)?.clone();
        self.stream_checked(&entry, 0, entry.len, output)
    }

    pub fn extract_range_to<W: Write>(
        &mut self,
        name: &str,
        start: u64,
        len: u64,
        output: &mut W,
    ) -> io::Result<()> {
        let entry = self.entry(name)?.clone();
        let end = start
            .checked_add(len)
            .ok_or_else(|| invalid("requested range overflow"))?;
        if end > entry.len {
            return Err(invalid("requested range exceeds tensor length"));
        }
        self.stream_checked(&entry, start, len, output)
    }

    fn entry(&self, name: &str) -> io::Result<&Entry> {
        self.entries
            .binary_search_by(|entry| entry.name.as_bytes().cmp(name.as_bytes()))
            .map(|index| &self.entries[index])
            .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "tensor not found"))
    }

    fn stream_checked<W: Write>(
        &mut self,
        entry: &Entry,
        range_start: u64,
        range_len: u64,
        output: &mut W,
    ) -> io::Result<()> {
        if entry
            .offset
            .checked_add(entry.len)
            .filter(|end| *end <= self.data_end)
            .is_none()
        {
            return Err(invalid("tensor range outside data section"));
        }
        self.input.seek(SeekFrom::Start(entry.offset))?;
        let range_end = range_start
            .checked_add(range_len)
            .ok_or_else(|| invalid("requested range overflow"))?;
        let mut remaining = entry.len;
        let mut position = 0u64;
        let mut checksum = Crc32c::new();
        let mut buffer = vec![0u8; self.limits.chunk_bytes];
        while remaining > 0 {
            let count = remaining.min(buffer.len() as u64) as usize;
            self.input.read_exact(&mut buffer[..count])?;
            checksum.update(&buffer[..count]);
            let chunk_start = position;
            let chunk_end = position + count as u64;
            let copy_start = chunk_start.max(range_start);
            let copy_end = chunk_end.min(range_end);
            if copy_start < copy_end {
                let offset = (copy_start - chunk_start) as usize;
                let bytes = (copy_end - copy_start) as usize;
                output.write_all(&buffer[offset..offset + bytes])?;
            }
            remaining -= count as u64;
            position = chunk_end;
        }
        if checksum.finish() != entry.checksum {
            return Err(invalid("tensor checksum mismatch"));
        }
        Ok(())
    }
}

fn validate_metadata(
    name: &str,
    dtype: &str,
    shape: &[u64],
    len: u64,
    limits: &Limits,
) -> io::Result<()> {
    if name.is_empty() || name.len() > limits.max_name_bytes || name.len() > u16::MAX as usize {
        return Err(invalid("invalid tensor name length"));
    }
    if dtype.is_empty() || dtype.len() > limits.max_dtype_bytes || dtype.len() > u16::MAX as usize {
        return Err(invalid("invalid dtype length"));
    }
    if shape.len() > limits.max_rank || shape.len() > u16::MAX as usize {
        return Err(invalid("tensor rank limit exceeded"));
    }
    if len > limits.max_tensor_bytes {
        return Err(invalid("tensor size limit exceeded"));
    }
    let elements = shape
        .iter()
        .try_fold(1u64, |product, dimension| product.checked_mul(*dimension))
        .ok_or_else(|| invalid("shape element count overflow"))?;
    if elements == 0 && len != 0 {
        return Err(invalid("zero-element tensor must have an empty payload"));
    }
    if elements > 0 && len == 0 {
        return Err(invalid("nonempty tensor must have a payload"));
    }
    Ok(())
}

fn encoded_index_len(entries: &[Entry]) -> io::Result<u64> {
    entries.iter().try_fold(12u64, |size, entry| {
        let name = u64::try_from(entry.name.len()).map_err(|_| invalid("name length overflow"))?;
        let dtype =
            u64::try_from(entry.dtype.len()).map_err(|_| invalid("dtype length overflow"))?;
        let dimensions = u64::try_from(entry.shape.len())
            .map_err(|_| invalid("rank overflow"))?
            .checked_mul(8)
            .ok_or_else(|| invalid("index size overflow"))?;
        size.checked_add(6)
            .and_then(|n| n.checked_add(name))
            .and_then(|n| n.checked_add(dtype))
            .and_then(|n| n.checked_add(dimensions))
            .and_then(|n| n.checked_add(20))
            .ok_or_else(|| invalid("index size overflow"))
    })
}

fn encode_index(entries: &[Entry], capacity: usize) -> io::Result<Vec<u8>> {
    let count = u32::try_from(entries.len()).map_err(|_| invalid("too many records"))?;
    let mut bytes = Vec::with_capacity(capacity);
    bytes.extend_from_slice(INDEX_MAGIC);
    bytes.extend_from_slice(&count.to_le_bytes());
    for entry in entries {
        bytes.extend_from_slice(&(entry.name.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&(entry.dtype.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&(entry.shape.len() as u16).to_le_bytes());
        bytes.extend_from_slice(entry.name.as_bytes());
        bytes.extend_from_slice(entry.dtype.as_bytes());
        for dimension in &entry.shape {
            bytes.extend_from_slice(&dimension.to_le_bytes());
        }
        bytes.extend_from_slice(&entry.offset.to_le_bytes());
        bytes.extend_from_slice(&entry.len.to_le_bytes());
        bytes.extend_from_slice(&entry.checksum.to_le_bytes());
    }
    Ok(bytes)
}

fn decode_index(bytes: &[u8], limits: &Limits, index_offset: u64) -> io::Result<Vec<Entry>> {
    if bytes.len() < 12 || &bytes[..8] != INDEX_MAGIC {
        return Err(invalid("invalid index header"));
    }
    let count = read_u32(&bytes[8..12]);
    if count > limits.max_records {
        return Err(invalid("record limit exceeded"));
    }
    if count as usize > bytes.len().saturating_sub(12) / 28 {
        return Err(invalid("record count exceeds available index data"));
    }
    let mut cursor = 12usize;
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let fixed_end = cursor
            .checked_add(6)
            .ok_or_else(|| invalid("index cursor overflow"))?;
        if fixed_end > bytes.len() {
            return Err(eof("truncated index record"));
        }
        let name_len = read_u16(&bytes[cursor..cursor + 2]) as usize;
        let dtype_len = read_u16(&bytes[cursor + 2..cursor + 4]) as usize;
        let rank = read_u16(&bytes[cursor + 4..fixed_end]) as usize;
        cursor = fixed_end;
        if name_len == 0
            || name_len > limits.max_name_bytes
            || dtype_len == 0
            || dtype_len > limits.max_dtype_bytes
            || rank > limits.max_rank
        {
            return Err(invalid("index metadata limit exceeded"));
        }
        let variable_len = name_len
            .checked_add(dtype_len)
            .and_then(|n| rank.checked_mul(8).and_then(|r| n.checked_add(r)))
            .and_then(|n| n.checked_add(20))
            .ok_or_else(|| invalid("index record size overflow"))?;
        let record_end = cursor
            .checked_add(variable_len)
            .ok_or_else(|| invalid("index cursor overflow"))?;
        if record_end > bytes.len() {
            return Err(eof("truncated index record"));
        }
        let name_end = cursor + name_len;
        let dtype_end = name_end + dtype_len;
        let name = std::str::from_utf8(&bytes[cursor..name_end])
            .map_err(|_| invalid("tensor name is not UTF-8"))?
            .to_owned();
        let dtype = std::str::from_utf8(&bytes[name_end..dtype_end])
            .map_err(|_| invalid("dtype is not UTF-8"))?
            .to_owned();
        let mut shape = Vec::with_capacity(rank);
        let mut at = dtype_end;
        for _ in 0..rank {
            shape.push(read_u64(&bytes[at..at + 8]));
            at += 8;
        }
        let offset = read_u64(&bytes[at..at + 8]);
        let len = read_u64(&bytes[at + 8..at + 16]);
        let checksum = read_u32(&bytes[at + 16..at + 20]);
        validate_metadata(&name, &dtype, &shape, len, limits)?;
        if offset
            .checked_add(len)
            .filter(|end| *end <= index_offset)
            .is_none()
        {
            return Err(invalid("tensor range overflow or outside data section"));
        }
        entries.push(Entry {
            name,
            dtype,
            shape,
            offset,
            len,
            checksum,
        });
        cursor = record_end;
    }
    if cursor != bytes.len() {
        return Err(invalid("trailing bytes in index"));
    }
    Ok(entries)
}

fn validate_entries(
    entries: &[Entry],
    data_start: u64,
    data_end: u64,
    limits: &Limits,
) -> io::Result<()> {
    let mut previous: Option<&str> = None;
    let mut ranges = Vec::with_capacity(entries.len());
    for entry in entries {
        validate_metadata(&entry.name, &entry.dtype, &entry.shape, entry.len, limits)?;
        if previous.is_some_and(|name| name >= entry.name.as_str()) {
            return Err(invalid("index names are not strictly sorted"));
        }
        previous = Some(&entry.name);
        let end = entry
            .offset
            .checked_add(entry.len)
            .ok_or_else(|| invalid("tensor range overflow"))?;
        if entry.offset < data_start || end > data_end {
            return Err(invalid("tensor payload outside data section"));
        }
        ranges.push((entry.offset, end));
    }
    ranges.sort_unstable();
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            return Err(invalid("tensor payloads overlap"));
        }
    }
    Ok(())
}

fn read_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}
fn read_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().expect("fixed-width slice"))
}
fn read_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().expect("fixed-width slice"))
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn eof(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, message)
}

fn crc32c(bytes: &[u8]) -> u32 {
    let mut crc = Crc32c::new();
    crc.update(bytes);
    crc.finish()
}

struct Crc32c(u32);
impl Crc32c {
    fn new() -> Self {
        Self(!0)
    }
    fn update(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= *byte as u32;
            for _ in 0..8 {
                self.0 = (self.0 >> 1) ^ (0x82f63b78 & (0u32.wrapping_sub(self.0 & 1)));
            }
        }
    }
    fn finish(self) -> u32 {
        !self.0
    }
}
