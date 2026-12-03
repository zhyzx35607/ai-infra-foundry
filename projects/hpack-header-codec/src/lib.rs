mod huffman;
mod static_table;

use std::collections::VecDeque;
use std::fmt;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeaderField {
    pub name: Vec<u8>,
    pub value: Vec<u8>,
    /// Preserve the never-indexed intent when forwarding a decoded field.
    pub never_index: bool,
}

impl HeaderField {
    pub fn new(name: impl AsRef<str>, value: impl AsRef<str>) -> Self {
        Self {
            name: name.as_ref().as_bytes().to_vec(),
            value: value.as_ref().as_bytes().to_vec(),
            never_index: false,
        }
    }

    /// Construct a field from arbitrary octets, as permitted by HPACK strings.
    pub fn from_bytes(name: impl AsRef<[u8]>, value: impl AsRef<[u8]>) -> Self {
        Self {
            name: name.as_ref().to_vec(),
            value: value.as_ref().to_vec(),
            never_index: false,
        }
    }

    pub fn sensitive(name: impl AsRef<str>, value: impl AsRef<str>) -> Self {
        Self {
            name: name.as_ref().as_bytes().to_vec(),
            value: value.as_ref().as_bytes().to_vec(),
            never_index: true,
        }
    }

    pub fn sensitive_bytes(name: impl AsRef<[u8]>, value: impl AsRef<[u8]>) -> Self {
        Self {
            name: name.as_ref().to_vec(),
            value: value.as_ref().to_vec(),
            never_index: true,
        }
    }

    fn table_size(&self) -> Result<usize, HpackError> {
        self.name
            .len()
            .checked_add(self.value.len())
            .and_then(|size| size.checked_add(32))
            .ok_or(HpackError::IntegerOverflow)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_dynamic_table_size: usize,
    pub max_header_list_size: usize,
    pub max_compressed_block_size: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_dynamic_table_size: 4096,
            max_header_list_size: 64 * 1024,
            max_compressed_block_size: 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HpackError {
    IncompleteBlock,
    InvalidIndex(usize),
    TableSizeUpdateAfterField,
    TableSizeUpdateTooLarge { requested: usize, allowed: usize },
    TableSizeUpdateRequired,
    InvalidHuffmanCode,
    HuffmanEos,
    InvalidHuffmanPadding,
    HeaderListTooLarge { limit: usize },
    CompressedBlockTooLarge { limit: usize },
    IntegerOverflow,
    InvalidRepresentation,
}

impl fmt::Display for HpackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompleteBlock => {
                f.write_str("compressed header block ended mid-representation")
            }
            Self::InvalidIndex(index) => write!(f, "illegal HPACK table index {index}"),
            Self::TableSizeUpdateAfterField => {
                f.write_str("dynamic table size update appears after a field representation")
            }
            Self::TableSizeUpdateTooLarge { requested, allowed } => {
                write!(
                    f,
                    "table size update {requested} exceeds allowed maximum {allowed}"
                )
            }
            Self::TableSizeUpdateRequired => {
                f.write_str("table size update is required before the next field")
            }
            Self::InvalidHuffmanCode => f.write_str("invalid HPACK Huffman code"),
            Self::HuffmanEos => f.write_str("HPACK Huffman EOS symbol is forbidden in a string"),
            Self::InvalidHuffmanPadding => f.write_str("invalid HPACK Huffman padding"),
            Self::HeaderListTooLarge { limit } => {
                write!(f, "decoded header list exceeds configured limit {limit}")
            }
            Self::CompressedBlockTooLarge { limit } => {
                write!(
                    f,
                    "compressed header block exceeds configured limit {limit}"
                )
            }
            Self::IntegerOverflow => f.write_str("HPACK integer or size arithmetic overflow"),
            Self::InvalidRepresentation => f.write_str("invalid HPACK representation"),
        }
    }
}

impl std::error::Error for HpackError {}

#[derive(Clone, Debug)]
struct DynamicTable {
    entries: VecDeque<HeaderField>,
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

    fn resize(&mut self, capacity: usize) -> Result<(), HpackError> {
        self.capacity = capacity;
        self.evict_to_capacity()
    }

    fn evict_to_capacity(&mut self) -> Result<(), HpackError> {
        while self.size > self.capacity {
            let oldest = self.entries.pop_back().ok_or(HpackError::IntegerOverflow)?;
            self.size = self
                .size
                .checked_sub(oldest.table_size()?)
                .ok_or(HpackError::IntegerOverflow)?;
        }
        Ok(())
    }

    fn insert(&mut self, field: HeaderField) -> Result<(), HpackError> {
        let size = field.table_size()?;
        if size > self.capacity {
            self.entries.clear();
            self.size = 0;
            return Ok(());
        }
        while self
            .size
            .checked_add(size)
            .ok_or(HpackError::IntegerOverflow)?
            > self.capacity
        {
            let oldest = self.entries.pop_back().ok_or(HpackError::IntegerOverflow)?;
            self.size = self
                .size
                .checked_sub(oldest.table_size()?)
                .ok_or(HpackError::IntegerOverflow)?;
        }
        self.size = self
            .size
            .checked_add(size)
            .ok_or(HpackError::IntegerOverflow)?;
        self.entries.push_front(field);
        Ok(())
    }

    fn get(&self, index: usize) -> Option<&HeaderField> {
        index
            .checked_sub(static_table::STATIC_TABLE.len() + 1)
            .and_then(|dynamic_index| self.entries.get(dynamic_index))
    }

    fn find_exact(&self, name: &[u8], value: &[u8]) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.name == name && entry.value == value)
            .map(|index| static_table::STATIC_TABLE.len() + index + 1)
    }

    fn find_name(&self, name: &[u8]) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.name == name)
            .map(|index| static_table::STATIC_TABLE.len() + index + 1)
    }
}

fn static_exact(name: &[u8], value: &[u8]) -> Option<usize> {
    static_table::STATIC_TABLE
        .iter()
        .position(|(candidate_name, candidate_value)| {
            candidate_name.as_bytes() == name && candidate_value.as_bytes() == value
        })
        .map(|index| index + 1)
}

fn find_exact(table: &DynamicTable, name: &[u8], value: &[u8]) -> Option<usize> {
    static_exact(name, value).or_else(|| table.find_exact(name, value))
}

fn find_name(table: &DynamicTable, name: &[u8]) -> Option<usize> {
    static_table::STATIC_TABLE
        .iter()
        .position(|(candidate_name, _)| candidate_name.as_bytes() == name)
        .map(|index| index + 1)
        .or_else(|| table.find_name(name))
}

fn indexed_field_bytes(table: &DynamicTable, index: usize) -> Result<(&[u8], &[u8]), HpackError> {
    if index == 0 {
        return Err(HpackError::InvalidIndex(index));
    }
    if let Some((name, value)) = static_table::STATIC_TABLE.get(index - 1) {
        return Ok((name.as_bytes(), value.as_bytes()));
    }
    table
        .get(index)
        .map(|field| (field.name.as_slice(), field.value.as_slice()))
        .ok_or(HpackError::InvalidIndex(index))
}

fn checked_field_size(name: &[u8], value: &[u8]) -> Result<usize, HpackError> {
    name.len()
        .checked_add(value.len())
        .and_then(|size| size.checked_add(32))
        .ok_or(HpackError::IntegerOverflow)
}

/// Stateful HPACK encoder. One instance must be retained for a connection direction.
pub struct Encoder {
    table: DynamicTable,
    pending_smallest: Option<usize>,
    pending_final: Option<usize>,
}

impl Encoder {
    pub fn new(max_table_size: usize) -> Self {
        Self {
            table: DynamicTable::new(max_table_size),
            pending_smallest: None,
            pending_final: None,
        }
    }

    /// Change the peer-advertised capacity. The required update is emitted at the
    /// beginning of the next block; multiple changes retain the smallest and final values.
    pub fn set_max_table_size(&mut self, max_table_size: usize) -> Result<(), HpackError> {
        self.pending_smallest = Some(
            self.pending_smallest
                .map_or(max_table_size, |old| old.min(max_table_size)),
        );
        self.pending_final = Some(max_table_size);
        self.table.resize(max_table_size)
    }

    pub fn encode_block(&mut self, fields: &[HeaderField]) -> Result<Vec<u8>, HpackError> {
        let mut output = Vec::new();
        if let Some(final_size) = self.pending_final.take() {
            if let Some(smallest) = self.pending_smallest.take() {
                encode_integer(smallest, 5, 0x20, &mut output);
                if final_size != smallest {
                    encode_integer(final_size, 5, 0x20, &mut output);
                }
            } else {
                encode_integer(final_size, 5, 0x20, &mut output);
            }
        }

        for field in fields {
            let sensitive = field.never_index || is_sensitive_name(&field.name);
            if !sensitive {
                if let Some(index) = find_exact(&self.table, &field.name, &field.value) {
                    encode_integer(index, 7, 0x80, &mut output);
                    continue;
                }
            }

            let entry_size = field.table_size()?;
            let can_index =
                !sensitive && entry_size <= self.table.capacity && self.table.capacity != 0;
            if can_index {
                let name_index = find_name(&self.table, &field.name).unwrap_or(0);
                encode_integer(name_index, 6, 0x40, &mut output);
                if name_index == 0 {
                    encode_string(&field.name, &mut output);
                }
                encode_string(&field.value, &mut output);
                self.table.insert(field.clone())?;
            } else {
                let name_index = find_name(&self.table, &field.name).unwrap_or(0);
                let (prefix, marker) = if sensitive { (4, 0x10) } else { (4, 0x00) };
                encode_integer(name_index, prefix, marker, &mut output);
                if name_index == 0 {
                    encode_string(&field.name, &mut output);
                }
                encode_string(&field.value, &mut output);
            }
        }
        Ok(output)
    }
}

fn is_sensitive_name(name: &[u8]) -> bool {
    [
        "authorization",
        "proxy-authorization",
        "cookie",
        "set-cookie",
    ]
    .iter()
    .any(|sensitive| name.eq_ignore_ascii_case(sensitive.as_bytes()))
}

/// Stateful incremental HPACK decoder. Feed arbitrary fragments and set `end_headers`
/// only on the final fragment of each compressed header block.
pub struct Decoder {
    limits: Limits,
    table: DynamicTable,
    buffer: Vec<u8>,
    saw_field: bool,
    block_size: usize,
    header_list_size: usize,
    require_table_update: bool,
    pending_table_update_min: Option<usize>,
}

impl Decoder {
    pub fn new(limits: Limits) -> Self {
        Self {
            table: DynamicTable::new(limits.max_dynamic_table_size),
            limits,
            buffer: Vec::new(),
            saw_field: false,
            block_size: 0,
            header_list_size: 0,
            require_table_update: false,
            pending_table_update_min: None,
        }
    }

    /// Change the SETTINGS_HEADER_TABLE_SIZE limit visible to the encoder.
    pub fn set_max_dynamic_table_size(&mut self, max_size: usize) {
        let decreased = max_size < self.limits.max_dynamic_table_size;
        self.limits.max_dynamic_table_size = max_size;
        if decreased {
            self.require_table_update = true;
            self.pending_table_update_min = Some(
                self.pending_table_update_min
                    .map_or(max_size, |old| old.min(max_size)),
            );
        }
    }

    pub fn feed(
        &mut self,
        bytes: &[u8],
        end_headers: bool,
    ) -> Result<Vec<HeaderField>, HpackError> {
        self.block_size = self
            .block_size
            .checked_add(bytes.len())
            .ok_or(HpackError::IntegerOverflow)?;
        if self.block_size > self.limits.max_compressed_block_size {
            return Err(HpackError::CompressedBlockTooLarge {
                limit: self.limits.max_compressed_block_size,
            });
        }
        self.buffer.extend_from_slice(bytes);
        let mut output = Vec::new();
        let mut consumed = 0;
        loop {
            let parsed = match self.parse_next(&self.buffer[consumed..]) {
                Ok(parsed) => parsed,
                Err(error) => {
                    self.buffer.drain(..consumed);
                    return Err(error);
                }
            };
            match parsed {
                Some((parsed, used)) => {
                    consumed = consumed
                        .checked_add(used)
                        .ok_or(HpackError::IntegerOverflow)?;
                    if let Err(error) = self.apply_parsed(parsed, &mut output) {
                        self.buffer.drain(..consumed);
                        return Err(error);
                    }
                }
                None => break,
            }
        }
        self.buffer.drain(..consumed);
        if end_headers {
            if !self.buffer.is_empty() {
                return Err(HpackError::IncompleteBlock);
            }
            if self.require_table_update {
                return Err(HpackError::TableSizeUpdateRequired);
            }
            self.saw_field = false;
            self.block_size = 0;
            self.header_list_size = 0;
        }
        Ok(output)
    }

    fn apply_parsed(
        &mut self,
        parsed: Parsed,
        output: &mut Vec<HeaderField>,
    ) -> Result<(), HpackError> {
        match parsed {
            Parsed::Field { field, incremental } => {
                let size = field.table_size()?;
                let total = self
                    .header_list_size
                    .checked_add(size)
                    .ok_or(HpackError::IntegerOverflow)?;
                if total > self.limits.max_header_list_size {
                    return Err(HpackError::HeaderListTooLarge {
                        limit: self.limits.max_header_list_size,
                    });
                }
                if self.require_table_update {
                    return Err(HpackError::TableSizeUpdateRequired);
                }
                if incremental {
                    self.table.insert(field.clone())?;
                }
                self.header_list_size = total;
                self.saw_field = true;
                output.push(field);
            }
            Parsed::TableSize(size) => {
                if self.saw_field {
                    return Err(HpackError::TableSizeUpdateAfterField);
                }
                let allowed = self
                    .pending_table_update_min
                    .unwrap_or(self.limits.max_dynamic_table_size);
                if size > allowed {
                    return Err(HpackError::TableSizeUpdateTooLarge {
                        requested: size,
                        allowed,
                    });
                }
                self.table.resize(size)?;
                self.require_table_update = false;
                self.pending_table_update_min = None;
            }
        }
        Ok(())
    }

    fn parse_next(&self, input: &[u8]) -> Result<Option<(Parsed, usize)>, HpackError> {
        if input.is_empty() {
            return Ok(None);
        }
        let first = input[0];
        if first & 0x80 != 0 {
            let Some((index, used)) = try_integer(input, 0, 7)? else {
                return Ok(None);
            };
            let (name, value) = indexed_field_bytes(&self.table, index)?;
            self.check_field_size_limit(checked_field_size(name, value)?)?;
            let field = HeaderField::from_bytes(name, value);
            return Ok(Some((
                Parsed::Field {
                    field,
                    incremental: false,
                },
                used,
            )));
        }
        if first & 0xe0 == 0x20 {
            let Some((size, used)) = try_integer(input, 0, 5)? else {
                return Ok(None);
            };
            return Ok(Some((Parsed::TableSize(size), used)));
        }

        let (prefix_bits, incremental, never_index) = if first & 0xc0 == 0x40 {
            (6, true, false)
        } else if first & 0xf0 == 0x10 {
            (4, false, true)
        } else if first & 0xf0 == 0x00 {
            (4, false, false)
        } else {
            return Err(HpackError::InvalidRepresentation);
        };

        let Some((name_index, mut pos)) = try_integer(input, 0, prefix_bits)? else {
            return Ok(None);
        };
        let mut name = if name_index == 0 {
            None
        } else {
            let (name, _) = indexed_field_bytes(&self.table, name_index)?;
            let minimum = 32usize
                .checked_add(name.len())
                .ok_or(HpackError::IntegerOverflow)?;
            self.check_field_size_limit(minimum)?;
            Some(name.to_vec())
        };
        let base_budget = self.remaining_header_budget(32)?;
        if name.is_none() {
            match try_string(input, &mut pos, base_budget)? {
                Some(bytes) => name = Some(bytes),
                None => return Ok(None),
            }
        }
        let name = name.expect("name decoded or indexed");
        let value_budget = self.remaining_header_budget(
            32usize
                .checked_add(name.len())
                .ok_or(HpackError::IntegerOverflow)?,
        )?;
        let value = match try_string(input, &mut pos, value_budget)? {
            Some(bytes) => bytes,
            None => return Ok(None),
        };
        let field = HeaderField {
            name,
            value,
            never_index,
        };
        self.check_field_size_limit(checked_field_size(&field.name, &field.value)?)?;
        Ok(Some((Parsed::Field { field, incremental }, pos)))
    }

    fn remaining_header_budget(&self, reserved: usize) -> Result<usize, HpackError> {
        let minimum = self
            .header_list_size
            .checked_add(reserved)
            .ok_or(HpackError::IntegerOverflow)?;
        self.limits.max_header_list_size.checked_sub(minimum).ok_or(
            HpackError::HeaderListTooLarge {
                limit: self.limits.max_header_list_size,
            },
        )
    }

    fn check_field_size_limit(&self, field_size: usize) -> Result<(), HpackError> {
        let total = self
            .header_list_size
            .checked_add(field_size)
            .ok_or(HpackError::IntegerOverflow)?;
        if total > self.limits.max_header_list_size {
            return Err(HpackError::HeaderListTooLarge {
                limit: self.limits.max_header_list_size,
            });
        }
        Ok(())
    }
}

enum Parsed {
    Field {
        field: HeaderField,
        incremental: bool,
    },
    TableSize(usize),
}

fn try_integer(
    input: &[u8],
    start: usize,
    prefix_bits: u8,
) -> Result<Option<(usize, usize)>, HpackError> {
    if start >= input.len() {
        return Ok(None);
    }
    let mask = (1u16 << prefix_bits) as u8 - 1;
    let first = (input[start] & mask) as usize;
    if first < mask as usize {
        return Ok(Some((first, start + 1)));
    }
    let mut value = first;
    let mut shift = 0u32;
    let mut pos = start + 1;
    loop {
        let Some(byte) = input.get(pos).copied() else {
            return Ok(None);
        };
        pos += 1;
        let low_bits = (byte & 0x7f) as usize;
        if low_bits > (usize::MAX >> shift) {
            return Err(HpackError::IntegerOverflow);
        }
        let piece = low_bits << shift;
        value = value
            .checked_add(piece)
            .ok_or(HpackError::IntegerOverflow)?;
        if byte & 0x80 == 0 {
            return Ok(Some((value, pos)));
        }
        shift = shift.checked_add(7).ok_or(HpackError::IntegerOverflow)?;
        if shift >= usize::BITS {
            return Err(HpackError::IntegerOverflow);
        }
    }
}

fn try_string(
    input: &[u8],
    pos: &mut usize,
    max_output: usize,
) -> Result<Option<Vec<u8>>, HpackError> {
    let Some(first) = input.get(*pos).copied() else {
        return Ok(None);
    };
    let huffman = first & 0x80 != 0;
    let Some((length, after_length)) = try_integer(input, *pos, 7)? else {
        return Ok(None);
    };
    let end = after_length
        .checked_add(length)
        .ok_or(HpackError::IntegerOverflow)?;
    if end > input.len() {
        return Ok(None);
    }
    if huffman {
        let decoded =
            huffman::decode(&input[after_length..end], max_output).map_err(
                |error| match error {
                    huffman::HuffmanError::InvalidCode => HpackError::InvalidHuffmanCode,
                    huffman::HuffmanError::EosSymbol => HpackError::HuffmanEos,
                    huffman::HuffmanError::InvalidPadding => HpackError::InvalidHuffmanPadding,
                    huffman::HuffmanError::OutputLimit => {
                        HpackError::HeaderListTooLarge { limit: max_output }
                    }
                },
            )?;
        *pos = end;
        Ok(Some(decoded))
    } else {
        if length > max_output {
            return Err(HpackError::HeaderListTooLarge { limit: max_output });
        }
        *pos = end;
        Ok(Some(input[after_length..end].to_vec()))
    }
}

fn encode_integer(value: usize, prefix_bits: u8, marker: u8, output: &mut Vec<u8>) {
    let mask = ((1u16 << prefix_bits) - 1) as usize;
    if value < mask {
        output.push(marker | value as u8);
        return;
    }
    output.push(marker | mask as u8);
    let mut remainder = value - mask;
    while remainder >= 128 {
        output.push((remainder as u8 & 0x7f) | 0x80);
        remainder >>= 7;
    }
    output.push(remainder as u8);
}

fn encode_string(value: &[u8], output: &mut Vec<u8>) {
    let encoded = huffman::encode(value);
    if encoded.len() < value.len() {
        encode_integer(encoded.len(), 7, 0x80, output);
        output.extend_from_slice(&encoded);
    } else {
        encode_integer(value.len(), 7, 0, output);
        output.extend_from_slice(value);
    }
}

/// Decode a complete compressed block while retaining this decoder's table state.
pub fn decode_block(decoder: &mut Decoder, block: &[u8]) -> Result<Vec<HeaderField>, HpackError> {
    decoder.feed(block, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(value: &str) -> Vec<u8> {
        value
            .as_bytes()
            .chunks(2)
            .map(|pair| {
                let pair = std::str::from_utf8(pair).unwrap();
                u8::from_str_radix(pair, 16).unwrap()
            })
            .collect()
    }

    #[test]
    fn rfc_static_index_and_dynamic_reuse() {
        let mut decoder = Decoder::new(Limits::default());
        assert_eq!(
            decode_block(&mut decoder, &[0x82]).unwrap(),
            vec![HeaderField::new(":method", "GET")]
        );
        let mut encoder = Encoder::new(128);
        let repeated = vec![HeaderField::new("x-repeat", "same")];
        let first = encoder.encode_block(&repeated).unwrap();
        let second = encoder.encode_block(&repeated).unwrap();
        let mut decoder = Decoder::new(Limits {
            max_dynamic_table_size: 128,
            ..Limits::default()
        });
        assert_eq!(decode_block(&mut decoder, &first).unwrap(), repeated);
        assert_eq!(decode_block(&mut decoder, &second).unwrap(), repeated);
        assert_eq!(second, vec![0xbe]);
    }

    #[test]
    fn fragments_and_sensitive_policy_round_trip() {
        let mut encoder = Encoder::new(128);
        let fields = vec![
            HeaderField::new("x-test", "fragmented value"),
            HeaderField::sensitive("Authorization", "secret"),
        ];
        let encoded = encoder.encode_block(&fields).unwrap();
        let mut decoder = Decoder::new(Limits {
            max_dynamic_table_size: 128,
            ..Limits::default()
        });
        let mut decoded = Vec::new();
        for (index, byte) in encoded.iter().enumerate() {
            decoded.extend(decoder.feed(&[*byte], index + 1 == encoded.len()).unwrap());
        }
        assert_eq!(decoded, fields);
        assert!(encoded.iter().any(|byte| byte & 0xf0 == 0x10));
    }

    #[test]
    fn octet_values_and_table_size_updates_round_trip() {
        let octets = vec![HeaderField::from_bytes(b"x-octets", [0xff, 0x80, 0x00])];
        let mut encoder = Encoder::new(128);
        let mut decoder = Decoder::new(Limits {
            max_dynamic_table_size: 128,
            ..Limits::default()
        });
        assert_eq!(
            decode_block(&mut decoder, &encoder.encode_block(&octets).unwrap()).unwrap(),
            octets
        );

        assert_eq!(encoder.set_max_table_size(16), Ok(()));
        decoder.set_max_dynamic_table_size(16);
        assert_eq!(encoder.set_max_table_size(64), Ok(()));
        decoder.set_max_dynamic_table_size(64);
        let field = vec![HeaderField::new("x-after-resize", "value")];
        let block = encoder.encode_block(&field).unwrap();
        assert_eq!(&block[..3], &[0x30, 0x3f, 0x21]);
        assert_eq!(decode_block(&mut decoder, &block).unwrap(), field);
    }

    #[test]
    fn decoder_requires_smallest_pending_table_size_update() {
        let mut decoder = Decoder::new(Limits::default());
        decoder.set_max_dynamic_table_size(1024);
        decoder.set_max_dynamic_table_size(2048);
        let too_large_first = [0x3f, 0xe1, 0x0f]; // 2048
        assert_eq!(
            decode_block(&mut decoder, &too_large_first),
            Err(HpackError::TableSizeUpdateTooLarge {
                requested: 2048,
                allowed: 1024,
            })
        );

        let mut decoder = Decoder::new(Limits::default());
        decoder.set_max_dynamic_table_size(1024);
        decoder.set_max_dynamic_table_size(2048);
        assert_eq!(
            decode_block(&mut decoder, &[0x3f, 0xe1, 0x07, 0x3f, 0xe1, 0x0f]),
            Ok(vec![])
        );
    }

    #[test]
    fn rejects_bad_index_update_placement_and_header_expansion() {
        let mut decoder = Decoder::new(Limits::default());
        assert_eq!(
            decode_block(&mut decoder, &[0x80]),
            Err(HpackError::InvalidIndex(0))
        );
        let mut decoder = Decoder::new(Limits::default());
        assert_eq!(
            decode_block(&mut decoder, &[0x82, 0x20]),
            Err(HpackError::TableSizeUpdateAfterField)
        );
        let mut decoder = Decoder::new(Limits {
            max_header_list_size: 35,
            ..Limits::default()
        });
        assert!(matches!(
            decode_block(&mut decoder, &hex("000178056162636465")),
            Err(HpackError::HeaderListTooLarge { .. })
        ));
    }
}
