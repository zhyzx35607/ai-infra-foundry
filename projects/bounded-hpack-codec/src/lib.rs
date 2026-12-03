//! A bounded, stateful implementation of the HPACK header compression format.
//!
//! Each [`Decoder`] and [`Encoder`] represents one HTTP/2 compression context.
//! Header blocks may be supplied in arbitrary chunks with [`Decoder::feed`];
//! [`Decoder::finish`] reports incomplete encodings and commits table changes
//! only after a complete block has been validated.

use std::collections::VecDeque;
use std::fmt;

pub mod huffman;
mod static_table;

const STATIC_TABLE_LEN: usize = 61;
const DEFAULT_TABLE_SIZE: usize = 4_096;

/// One decoded HPACK field. Set `sensitive` to force never-indexed encoding.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Header {
    pub name: Vec<u8>,
    pub value: Vec<u8>,
    pub sensitive: bool,
}

impl Header {
    pub fn new(name: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            sensitive: false,
        }
    }

    pub fn sensitive(name: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            sensitive: true,
        }
    }

    fn entry_size(&self) -> usize {
        self.name
            .len()
            .saturating_add(self.value.len())
            .saturating_add(32)
    }
}

/// Resource limits shared by the decoder and encoder.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Maximum number of compressed bytes in one header block / encoded block.
    pub max_compressed_bytes: usize,
    /// Maximum decoded header-list size (name + value + 32 bytes per field).
    pub max_decoded_bytes: usize,
    /// Maximum dynamic table capacity, in HPACK octets.
    pub max_dynamic_table_size: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_compressed_bytes: 1 << 20,
            max_decoded_bytes: 1 << 20,
            max_dynamic_table_size: DEFAULT_TABLE_SIZE,
        }
    }
}

/// Errors found while reading, validating, or writing a header block.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    TruncatedInput,
    InvalidInteger,
    IntegerOverflow,
    InvalidIndex(usize),
    InvalidRepresentation(u8),
    TableSizeUpdateAfterHeader,
    TableSizeExceeded { requested: usize, allowed: usize },
    DecodedLimitExceeded { limit: usize },
    CompressedLimitExceeded { limit: usize },
    InvalidHuffman(huffman::HuffmanError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedInput => write!(f, "truncated HPACK header block"),
            Self::InvalidInteger => write!(f, "invalid HPACK prefix integer"),
            Self::IntegerOverflow => write!(f, "HPACK prefix integer overflow"),
            Self::InvalidIndex(index) => write!(f, "invalid HPACK table index {index}"),
            Self::InvalidRepresentation(byte) => {
                write!(f, "invalid HPACK representation byte 0x{byte:02x}")
            }
            Self::TableSizeUpdateAfterHeader => {
                write!(f, "dynamic table size update appears after a header field")
            }
            Self::TableSizeExceeded { requested, allowed } => write!(
                f,
                "dynamic table size {requested} exceeds configured limit {allowed}"
            ),
            Self::DecodedLimitExceeded { limit } => {
                write!(f, "decoded header list exceeds configured limit {limit}")
            }
            Self::CompressedLimitExceeded { limit } => {
                write!(
                    f,
                    "compressed header block exceeds configured limit {limit}"
                )
            }
            Self::InvalidHuffman(error) => write!(f, "invalid HPACK Huffman string: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<huffman::HuffmanError> for Error {
    fn from(value: huffman::HuffmanError) -> Self {
        Self::InvalidHuffman(value)
    }
}

#[derive(Clone, Debug)]
struct DynamicTable {
    entries: VecDeque<Header>,
    size: usize,
    capacity: usize,
}

impl DynamicTable {
    fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            size: 0,
            capacity,
        }
    }

    fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity;
        self.evict_to_capacity();
    }

    fn add(&mut self, field: Header) {
        let size = field.entry_size();
        if size > self.capacity {
            self.entries.clear();
            self.size = 0;
            return;
        }
        self.entries.push_front(field);
        self.size += size;
        self.evict_to_capacity();
    }

    fn evict_to_capacity(&mut self) {
        while self.size > self.capacity {
            if let Some(field) = self.entries.pop_back() {
                self.size -= field.entry_size();
            } else {
                self.size = 0;
                break;
            }
        }
    }

    fn get(&self, index: usize) -> Option<Header> {
        if index <= STATIC_TABLE_LEN {
            let (name, value) = static_table::get(index)?;
            return Some(Header::new(name, value));
        }
        self.entries
            .get(index.checked_sub(STATIC_TABLE_LEN + 1)?)
            .cloned()
    }

    fn find_exact(&self, name: &[u8], value: &[u8]) -> Option<usize> {
        for index in 1..=STATIC_TABLE_LEN {
            if let Some((candidate_name, candidate_value)) = static_table::get(index) {
                if candidate_name == name && candidate_value == value {
                    return Some(index);
                }
            }
        }
        self.entries
            .iter()
            .position(|field| field.name == name && field.value == value)
            .map(|position| STATIC_TABLE_LEN + position + 1)
    }

    fn find_name(&self, name: &[u8]) -> Option<usize> {
        for index in 1..=STATIC_TABLE_LEN {
            if let Some((candidate_name, _)) = static_table::get(index) {
                if candidate_name == name {
                    return Some(index);
                }
            }
        }
        self.entries
            .iter()
            .position(|field| field.name == name)
            .map(|position| STATIC_TABLE_LEN + position + 1)
    }
}

/// Stateful decoder. Each call to `finish` ends one header block while
/// retaining the dynamic table for the next block.
pub struct Decoder {
    limits: Limits,
    table: DynamicTable,
    pending: Vec<u8>,
    finished: bool,
}

impl Decoder {
    pub fn new(limits: Limits) -> Self {
        let capacity = limits.max_dynamic_table_size.min(DEFAULT_TABLE_SIZE);
        Self {
            limits,
            table: DynamicTable::new(capacity),
            pending: Vec::new(),
            finished: false,
        }
    }

    /// Accept another chunk from the current header block.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Header>, Error> {
        if self.finished {
            self.pending.clear();
            self.finished = false;
        }
        let new_len = self.pending.len().saturating_add(bytes.len());
        if new_len > self.limits.max_compressed_bytes {
            return Err(Error::CompressedLimitExceeded {
                limit: self.limits.max_compressed_bytes,
            });
        }
        self.pending.extend_from_slice(bytes);
        Ok(Vec::new())
    }

    /// Validate and decode the current block. Calling this twice without an
    /// intervening `feed` returns an empty result.
    pub fn finish(&mut self) -> Result<Vec<Header>, Error> {
        if self.finished {
            return Ok(Vec::new());
        }
        let input = std::mem::take(&mut self.pending);
        self.finished = true;
        decode_block(&input, &self.limits, &mut self.table)
    }

    /// Decode a complete header block in one call.
    pub fn decode(&mut self, bytes: &[u8]) -> Result<Vec<Header>, Error> {
        self.feed(bytes)?;
        self.finish()
    }

    pub fn dynamic_table_size(&self) -> usize {
        self.table.size
    }
}

fn decode_block(
    input: &[u8],
    limits: &Limits,
    table: &mut DynamicTable,
) -> Result<Vec<Header>, Error> {
    if input.len() > limits.max_compressed_bytes {
        return Err(Error::CompressedLimitExceeded {
            limit: limits.max_compressed_bytes,
        });
    }
    let mut working_table = table.clone();
    let mut cursor = 0;
    let mut headers = Vec::new();
    let mut decoded_size = 0usize;
    let mut saw_header = false;

    while cursor < input.len() {
        let first = input[cursor];
        if first & 0x80 != 0 {
            saw_header = true;
            let index = read_integer(input, &mut cursor, 7)?;
            if index == 0 {
                return Err(Error::InvalidIndex(index));
            }
            let field = working_table.get(index).ok_or(Error::InvalidIndex(index))?;
            decoded_size = add_decoded_size(decoded_size, &field, limits.max_decoded_bytes)?;
            headers.push(field);
        } else if first & 0x40 != 0 {
            saw_header = true;
            let name_index = read_integer(input, &mut cursor, 6)?;
            let name = read_name(
                input,
                &mut cursor,
                name_index,
                &working_table,
                limits,
                decoded_size,
            )?;
            let remaining =
                remaining_field_bytes(decoded_size, limits.max_decoded_bytes, name.len())?;
            let value = read_string(input, &mut cursor, remaining)?;
            let field = Header::new(name, value);
            decoded_size = add_decoded_size(decoded_size, &field, limits.max_decoded_bytes)?;
            working_table.add(field.clone());
            headers.push(field);
        } else if first & 0x20 != 0 {
            if saw_header {
                return Err(Error::TableSizeUpdateAfterHeader);
            }
            let size = read_integer(input, &mut cursor, 5)?;
            if size > limits.max_dynamic_table_size {
                return Err(Error::TableSizeExceeded {
                    requested: size,
                    allowed: limits.max_dynamic_table_size,
                });
            }
            working_table.set_capacity(size);
        } else {
            saw_header = true;
            let never_indexed = first & 0x10 != 0;
            let name_index = read_integer(input, &mut cursor, 4)?;
            let name = read_name(
                input,
                &mut cursor,
                name_index,
                &working_table,
                limits,
                decoded_size,
            )?;
            let remaining =
                remaining_field_bytes(decoded_size, limits.max_decoded_bytes, name.len())?;
            let value = read_string(input, &mut cursor, remaining)?;
            let field = Header {
                name,
                value,
                sensitive: never_indexed,
            };
            decoded_size = add_decoded_size(decoded_size, &field, limits.max_decoded_bytes)?;
            headers.push(field);
        }
    }

    *table = working_table;
    Ok(headers)
}

fn read_name(
    input: &[u8],
    cursor: &mut usize,
    name_index: usize,
    table: &DynamicTable,
    limits: &Limits,
    decoded_size: usize,
) -> Result<Vec<u8>, Error> {
    if name_index == 0 {
        let remaining = remaining_field_bytes(decoded_size, limits.max_decoded_bytes, 0)?;
        read_string(input, cursor, remaining)
    } else {
        table
            .get(name_index)
            .map(|field| field.name)
            .ok_or(Error::InvalidIndex(name_index))
    }
}

fn remaining_field_bytes(
    decoded_size: usize,
    limit: usize,
    name_len: usize,
) -> Result<usize, Error> {
    let base = decoded_size
        .checked_add(32)
        .and_then(|value| value.checked_add(name_len))
        .ok_or(Error::DecodedLimitExceeded { limit })?;
    limit
        .checked_sub(base)
        .ok_or(Error::DecodedLimitExceeded { limit })
}

fn add_decoded_size(current: usize, field: &Header, limit: usize) -> Result<usize, Error> {
    let new_size = current
        .checked_add(field.entry_size())
        .ok_or(Error::DecodedLimitExceeded { limit })?;
    if new_size > limit {
        return Err(Error::DecodedLimitExceeded { limit });
    }
    Ok(new_size)
}

fn read_string(input: &[u8], cursor: &mut usize, limit: usize) -> Result<Vec<u8>, Error> {
    if *cursor >= input.len() {
        return Err(Error::TruncatedInput);
    }
    let huffman_encoded = input[*cursor] & 0x80 != 0;
    let length = read_integer(input, cursor, 7)?;
    let end = cursor.checked_add(length).ok_or(Error::IntegerOverflow)?;
    if end > input.len() {
        return Err(Error::TruncatedInput);
    }
    let encoded = &input[*cursor..end];
    *cursor = end;
    if huffman_encoded {
        Ok(huffman::decode(encoded, limit)?)
    } else {
        if encoded.len() > limit {
            return Err(Error::DecodedLimitExceeded { limit });
        }
        Ok(encoded.to_vec())
    }
}

fn read_integer(input: &[u8], cursor: &mut usize, prefix_bits: u8) -> Result<usize, Error> {
    if *cursor >= input.len() || prefix_bits == 0 || prefix_bits > 8 {
        return Err(Error::TruncatedInput);
    }
    let first = input[*cursor];
    *cursor += 1;
    let mask = (1u16 << prefix_bits) as u8 - 1;
    let initial = (first & mask) as usize;
    if initial < mask as usize {
        return Ok(initial);
    }
    let mut value = initial;
    let mut shift = 0u32;
    loop {
        let byte = *input.get(*cursor).ok_or(Error::TruncatedInput)?;
        *cursor += 1;
        let payload = (byte & 0x7f) as usize;
        if shift >= usize::BITS || payload > (usize::MAX >> shift) {
            return Err(Error::IntegerOverflow);
        }
        let chunk = payload << shift;
        value = value.checked_add(chunk).ok_or(Error::IntegerOverflow)?;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift = shift.checked_add(7).ok_or(Error::IntegerOverflow)?;
    }
}

fn write_integer(out: &mut Vec<u8>, value: usize, prefix_bits: u8, prefix: u8) {
    let mask = (1u16 << prefix_bits) as usize - 1;
    if value < mask {
        out.push(prefix | value as u8);
        return;
    }
    out.push(prefix | mask as u8);
    let mut rest = value - mask;
    while rest >= 128 {
        out.push((rest as u8 & 0x7f) | 0x80);
        rest >>= 7;
    }
    out.push(rest as u8);
}

/// Stateful encoder with a conservative indexing policy.
pub struct Encoder {
    limits: Limits,
    table: DynamicTable,
    pending_table_updates: Option<(usize, usize)>,
}

impl Encoder {
    pub fn new(limits: Limits) -> Self {
        let capacity = limits.max_dynamic_table_size.min(DEFAULT_TABLE_SIZE);
        let pending_table_updates =
            (capacity != DEFAULT_TABLE_SIZE).then_some((capacity, capacity));
        Self {
            limits,
            table: DynamicTable::new(capacity),
            pending_table_updates,
        }
    }

    /// Schedule a table-size update for the next header block.
    pub fn set_max_dynamic_table_size(&mut self, size: usize) -> Result<(), Error> {
        if size > self.limits.max_dynamic_table_size {
            return Err(Error::TableSizeExceeded {
                requested: size,
                allowed: self.limits.max_dynamic_table_size,
            });
        }
        if size == self.table.capacity && self.pending_table_updates.is_none() {
            return Ok(());
        }
        self.table.set_capacity(size);
        self.pending_table_updates = Some(match self.pending_table_updates {
            Some((minimum, _)) => (minimum.min(size), size),
            None => (size, size),
        });
        Ok(())
    }

    pub fn encode(&mut self, headers: &[Header]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        let mut table = self.table.clone();
        if let Some((minimum, final_size)) = self.pending_table_updates {
            write_integer(&mut out, minimum, 5, 0x20);
            if final_size != minimum {
                write_integer(&mut out, final_size, 5, 0x20);
            }
        }
        check_compressed_limit(out.len(), self.limits.max_compressed_bytes)?;

        let mut decoded_size = 0usize;
        for field in headers {
            decoded_size = add_decoded_size(decoded_size, field, self.limits.max_decoded_bytes)?;
            let sensitive = field.sensitive || is_sensitive_name(&field.name);
            if !sensitive {
                if let Some(index) = table.find_exact(&field.name, &field.value) {
                    write_integer(&mut out, index, 7, 0x80);
                    check_compressed_limit(out.len(), self.limits.max_compressed_bytes)?;
                    continue;
                }
            }

            let name_index = table.find_name(&field.name).unwrap_or(0);
            if sensitive {
                write_integer(&mut out, name_index, 4, 0x10);
            } else if field.entry_size() <= table.capacity && table.capacity != 0 {
                write_integer(&mut out, name_index, 6, 0x40);
            } else {
                write_integer(&mut out, name_index, 4, 0x00);
            }
            if name_index == 0 {
                write_string(&mut out, &field.name);
            }
            write_string(&mut out, &field.value);
            check_compressed_limit(out.len(), self.limits.max_compressed_bytes)?;

            if !sensitive && field.entry_size() <= table.capacity && table.capacity != 0 {
                table.add(field.clone());
            }
        }

        self.table = table;
        self.pending_table_updates = None;
        Ok(out)
    }

    pub fn dynamic_table_size(&self) -> usize {
        self.table.size
    }
}

fn is_sensitive_name(name: &[u8]) -> bool {
    [
        b"authorization".as_slice(),
        b"proxy-authorization".as_slice(),
        b"cookie".as_slice(),
        b"set-cookie".as_slice(),
    ]
    .iter()
    .any(|sensitive| name.eq_ignore_ascii_case(sensitive))
}

fn check_compressed_limit(size: usize, limit: usize) -> Result<(), Error> {
    if size > limit {
        Err(Error::CompressedLimitExceeded { limit })
    } else {
        Ok(())
    }
}

fn write_string(out: &mut Vec<u8>, value: &[u8]) {
    let huffman = huffman::encode(value);
    if huffman.len() < value.len() {
        write_integer(out, huffman.len(), 7, 0x80);
        out.extend_from_slice(&huffman);
    } else {
        write_integer(out, value.len(), 7, 0x00);
        out.extend_from_slice(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_request_examples_and_dynamic_reuse() {
        let first = [
            0x82, 0x86, 0x84, 0x41, 0x8c, 0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab,
            0x90, 0xf4, 0xff,
        ];
        let second = [
            0x82, 0x86, 0x84, 0xbe, 0x58, 0x86, 0xa8, 0xeb, 0x10, 0x64, 0x9c, 0xbf,
        ];
        let third = [
            0x82, 0x87, 0x85, 0xbf, 0x40, 0x88, 0x25, 0xa8, 0x49, 0xe9, 0x5b, 0xa9, 0x7d, 0x7f,
            0x89, 0x25, 0xa8, 0x49, 0xe9, 0x5b, 0xb8, 0xe8, 0xb4, 0xbf,
        ];
        let mut decoder = Decoder::new(Limits::default());
        let first_headers = decoder.decode(&first).unwrap();
        assert_eq!(first_headers[3].name, b":authority");
        assert_eq!(first_headers[3].value, b"www.example.com");
        assert_eq!(
            decoder.decode(&second).unwrap()[3].value,
            b"www.example.com"
        );
        assert_eq!(decoder.decode(&third).unwrap()[3].value, b"www.example.com");
    }

    #[test]
    fn streaming_truncation_and_size_limits_are_explicit() {
        let mut decoder = Decoder::new(Limits::default());
        let block = [0x40, 0x01, b'x', 0x01, b'y'];
        assert!(decoder.feed(&block[..2]).unwrap().is_empty());
        assert!(decoder.feed(&block[2..]).unwrap().is_empty());
        assert_eq!(
            decoder.finish().unwrap(),
            [Header::new(b"x".to_vec(), b"y".to_vec())]
        );

        let mut decoder = Decoder::new(Limits::default());
        decoder.feed(&[0x40, 0x03, b'f']).unwrap();
        assert_eq!(decoder.finish(), Err(Error::TruncatedInput));

        let tiny = Limits {
            max_compressed_bytes: 1,
            ..Limits::default()
        };
        let mut decoder = Decoder::new(tiny.clone());
        assert_eq!(
            decoder.feed(&[0x40, 0x00]),
            Err(Error::CompressedLimitExceeded { limit: 1 })
        );
        let mut encoder = Encoder::new(tiny);
        assert_eq!(
            encoder.encode(&[Header::new(b"x".to_vec(), b"y".to_vec())]),
            Err(Error::CompressedLimitExceeded { limit: 1 })
        );
        assert_eq!(encoder.dynamic_table_size(), 0);

        let decoded_limit = Limits {
            max_decoded_bytes: 33,
            ..Limits::default()
        };
        assert_eq!(
            Decoder::new(decoded_limit).decode(&[0x82]),
            Err(Error::DecodedLimitExceeded { limit: 33 })
        );
    }

    #[test]
    fn sensitive_headers_are_never_indexed_and_size_updates_precede_fields() {
        let mut encoder = Encoder::new(Limits::default());
        encoder.set_max_dynamic_table_size(256).unwrap();
        let encoded = encoder
            .encode(&[Header::sensitive(
                b"authorization".to_vec(),
                b"secret".to_vec(),
            )])
            .unwrap();
        assert_eq!(encoded[0], 0x3f);
        assert_eq!(encoded[1], 0xe1);
        assert_eq!(encoded[2], 0x01);
        let mut decoder = Decoder::new(Limits::default());
        let decoded = decoder.decode(&encoded).unwrap();
        assert!(decoded[0].sensitive);
        assert_eq!(decoded[0].value, b"secret");
        assert_eq!(encoder.dynamic_table_size(), 0);
        assert_eq!(decoder.dynamic_table_size(), 0);

        let mixed_case_cookie = encoder
            .encode(&[Header::new(b"Cookie".to_vec(), b"crumbs".to_vec())])
            .unwrap();
        assert_eq!(mixed_case_cookie[0] & 0xf0, 0x10);
        assert!(decoder.decode(&mixed_case_cookie).unwrap()[0].sensitive);
        assert_eq!(encoder.dynamic_table_size(), 0);
        assert_eq!(decoder.dynamic_table_size(), 0);
    }

    #[test]
    fn encoder_emits_minimum_then_final_table_size_update() {
        let mut encoder = Encoder::new(Limits::default());
        encoder.set_max_dynamic_table_size(100).unwrap();
        encoder.set_max_dynamic_table_size(200).unwrap();
        let encoded = encoder
            .encode(&[Header::new(b"x".to_vec(), b"y".to_vec())])
            .unwrap();
        assert_eq!(&encoded[..5], &[0x3f, 0x45, 0x3f, 0xa9, 0x01]);

        let mut decoder = Decoder::new(Limits::default());
        assert_eq!(
            decoder.decode(&encoded).unwrap(),
            [Header::new(&b"x"[..], &b"y"[..])]
        );
        assert_eq!(decoder.dynamic_table_size(), 34);
    }

    #[test]
    fn decoder_commits_dynamic_state_only_for_valid_blocks() {
        let mut decoder = Decoder::new(Limits::default());
        assert!(decoder.decode(&[0x40, 0x01, b'x', 0x01, b'y']).is_ok());
        let before = decoder.dynamic_table_size();
        assert!(decoder.decode(&[0x40, 0x01, b'z', 0x81]).is_err());
        assert_eq!(decoder.dynamic_table_size(), before);
    }

    #[test]
    fn configured_table_limit_and_eviction_are_enforced() {
        let mut limited = Decoder::new(Limits {
            max_dynamic_table_size: 63,
            ..Limits::default()
        });
        assert_eq!(
            limited.decode(&[0x3f, 0x21]),
            Err(Error::TableSizeExceeded {
                requested: 64,
                allowed: 63,
            })
        );

        let mut decoder = Decoder::new(Limits {
            max_dynamic_table_size: 64,
            ..Limits::default()
        });
        let inserted = decoder
            .decode(&[
                0x3f, 0x21, 0x40, 0x01, b'x', 0x01, b'a', 0x40, 0x01, b'y', 0x01, b'b',
            ])
            .unwrap();
        assert_eq!(
            inserted,
            [
                Header::new(b"x".to_vec(), b"a".to_vec()),
                Header::new(b"y".to_vec(), b"b".to_vec()),
            ]
        );
        assert_eq!(decoder.dynamic_table_size(), 34);
        assert_eq!(
            decoder.decode(&[0xbe]).unwrap(),
            [Header::new(b"y".to_vec(), b"b".to_vec())]
        );
        assert_eq!(decoder.decode(&[0xbf]), Err(Error::InvalidIndex(63)));
    }
}
