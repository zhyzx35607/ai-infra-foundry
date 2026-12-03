use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const MAGIC: &[u8; 4] = b"BMXI";
const VERSION: u16 = 1;
pub const BLOCK_SIZE: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentInput {
    pub id: u32,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentStats {
    pub doc_id: u32,
    pub length: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Posting {
    pub doc_id: u32,
    pub term_frequency: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostingBlock {
    pub start: u32,
    pub len: u32,
    pub max_tf: u32,
    pub min_doc_len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermPostings {
    pub term: String,
    pub postings: Vec<Posting>,
    pub blocks: Vec<PostingBlock>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub documents: Vec<DocumentStats>,
    pub terms: BTreeMap<String, TermPostings>,
    pub average_document_length: f64,
}

impl Segment {
    pub fn build(documents: &[DocumentInput]) -> Result<Self, String> {
        let doc_count = u32::try_from(documents.len())
            .map_err(|_| "document count exceeds the segment format limit".to_owned())?;
        let mut sorted_documents: Vec<&DocumentInput> = documents.iter().collect();
        sorted_documents.sort_unstable_by_key(|document| document.id);
        for pair in sorted_documents.windows(2) {
            if pair[0].id == pair[1].id {
                return Err(format!("duplicate document ID {}", pair[0].id));
            }
        }

        let mut stats = Vec::with_capacity(sorted_documents.len());
        let mut lengths = BTreeMap::new();
        let mut term_documents: BTreeMap<String, Vec<Posting>> = BTreeMap::new();
        let mut total_length = 0u64;

        for document in sorted_documents {
            let tokens = tokenize(&document.text);
            let length = u32::try_from(tokens.len())
                .map_err(|_| format!("document {} has too many tokens", document.id))?;
            total_length = total_length
                .checked_add(u64::from(length))
                .ok_or_else(|| "total document length overflow".to_owned())?;
            stats.push(DocumentStats {
                doc_id: document.id,
                length,
            });
            lengths.insert(document.id, length);

            let mut frequencies = BTreeMap::<String, u32>::new();
            for token in tokens {
                let frequency = frequencies.entry(token).or_default();
                *frequency = frequency.checked_add(1).ok_or_else(|| {
                    format!("term frequency overflow in document {}", document.id)
                })?;
            }
            for (term, term_frequency) in frequencies {
                term_documents.entry(term).or_default().push(Posting {
                    doc_id: document.id,
                    term_frequency,
                });
            }
        }

        let mut terms = BTreeMap::new();
        for (term, postings) in term_documents {
            let mut blocks = Vec::with_capacity(postings.len().div_ceil(BLOCK_SIZE));
            for start in (0..postings.len()).step_by(BLOCK_SIZE) {
                let end = start.saturating_add(BLOCK_SIZE).min(postings.len());
                let block_postings = &postings[start..end];
                let max_tf = block_postings
                    .iter()
                    .map(|posting| posting.term_frequency)
                    .max()
                    .ok_or_else(|| "internal error: empty posting block".to_owned())?;
                let min_doc_len = block_postings
                    .iter()
                    .map(|posting| {
                        lengths
                            .get(&posting.doc_id)
                            .copied()
                            .ok_or_else(|| "internal error: missing document length".to_owned())
                    })
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .min()
                    .ok_or_else(|| "internal error: empty posting block".to_owned())?;
                blocks.push(PostingBlock {
                    start: u32::try_from(start).map_err(|_| {
                        "posting offset exceeds the segment format limit".to_owned()
                    })?,
                    len: u32::try_from(end - start)
                        .map_err(|_| "posting block exceeds the segment format limit".to_owned())?,
                    max_tf,
                    min_doc_len,
                });
            }
            terms.insert(
                term.clone(),
                TermPostings {
                    term,
                    postings,
                    blocks,
                },
            );
        }

        let average_document_length = if doc_count == 0 {
            0.0
        } else {
            total_length as f64 / f64::from(doc_count)
        };
        Ok(Self {
            documents: stats,
            terms,
            average_document_length,
        })
    }

    pub fn write_to(&self, path: impl AsRef<Path>) -> Result<(), String> {
        validate_segment(self)?;
        let document_count = u32::try_from(self.documents.len())
            .map_err(|_| "document count exceeds the segment format limit".to_owned())?;
        let term_count = u32::try_from(self.terms.len())
            .map_err(|_| "term count exceeds the segment format limit".to_owned())?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&VERSION.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&document_count.to_le_bytes());
        bytes.extend_from_slice(&term_count.to_le_bytes());

        for document in &self.documents {
            bytes.extend_from_slice(&document.doc_id.to_le_bytes());
            bytes.extend_from_slice(&document.length.to_le_bytes());
        }

        for (term_key, term_postings) in &self.terms {
            let term_bytes = term_key.as_bytes();
            let term_len = u32::try_from(term_bytes.len())
                .map_err(|_| "term exceeds the segment format limit".to_owned())?;
            let posting_count = u32::try_from(term_postings.postings.len())
                .map_err(|_| "posting list exceeds the segment format limit".to_owned())?;
            let block_count = u32::try_from(term_postings.blocks.len())
                .map_err(|_| "block count exceeds the segment format limit".to_owned())?;
            bytes.extend_from_slice(&term_len.to_le_bytes());
            bytes.extend_from_slice(term_bytes);
            bytes.extend_from_slice(&posting_count.to_le_bytes());
            bytes.extend_from_slice(&block_count.to_le_bytes());

            for block in &term_postings.blocks {
                let start = usize::try_from(block.start)
                    .map_err(|_| "posting block offset does not fit this platform".to_owned())?;
                let len = usize::try_from(block.len)
                    .map_err(|_| "posting block length does not fit this platform".to_owned())?;
                let end = start
                    .checked_add(len)
                    .ok_or_else(|| "posting block range overflow".to_owned())?;
                let postings = term_postings
                    .postings
                    .get(start..end)
                    .ok_or_else(|| "posting block range is outside the posting list".to_owned())?;
                let mut payload = Vec::new();
                let mut previous_doc_id = 0u32;
                for (index, posting) in postings.iter().enumerate() {
                    let delta = if index == 0 {
                        posting.doc_id
                    } else {
                        posting
                            .doc_id
                            .checked_sub(previous_doc_id)
                            .ok_or_else(|| "posting IDs are not strictly increasing".to_owned())?
                    };
                    encode_varint(delta, &mut payload);
                    encode_varint(posting.term_frequency, &mut payload);
                    previous_doc_id = posting.doc_id;
                }
                let payload_len = u32::try_from(payload.len()).map_err(|_| {
                    "encoded posting block exceeds the segment format limit".to_owned()
                })?;
                bytes.extend_from_slice(&block.len.to_le_bytes());
                bytes.extend_from_slice(&block.max_tf.to_le_bytes());
                bytes.extend_from_slice(&block.min_doc_len.to_le_bytes());
                bytes.extend_from_slice(&payload_len.to_le_bytes());
                bytes.extend_from_slice(&payload);
            }
        }

        fs::write(path, bytes).map_err(|error| format!("cannot write segment: {error}"))
    }

    pub fn read_from(path: impl AsRef<Path>) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|error| format!("cannot read segment: {error}"))?;
        Self::decode(&bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut reader = Reader::new(bytes);
        if reader.take(MAGIC.len())? != MAGIC {
            return Err("malformed index: invalid segment magic".to_owned());
        }
        let version = reader.read_u16()?;
        if version != VERSION {
            return Err(format!(
                "malformed index: unsupported segment version {version}"
            ));
        }
        if reader.read_u16()? != 0 {
            return Err("malformed index: reserved header bits are nonzero".to_owned());
        }
        let document_count = reader.read_u32()?;
        let term_count = reader.read_u32()?;
        let document_bytes = usize::try_from(document_count)
            .ok()
            .and_then(|count| count.checked_mul(8))
            .ok_or_else(|| "malformed index: document table length overflow".to_owned())?;
        if document_bytes > reader.remaining() {
            return Err("malformed index: truncated document table".to_owned());
        }

        let mut documents = Vec::with_capacity(usize::try_from(document_count).map_err(|_| {
            "malformed index: document count does not fit this platform".to_owned()
        })?);
        let mut document_lengths = BTreeMap::new();
        let mut previous_doc_id = None;
        let mut total_length = 0u64;
        for _ in 0..document_count {
            let doc_id = reader.read_u32()?;
            let length = reader.read_u32()?;
            if previous_doc_id.is_some_and(|previous| doc_id <= previous) {
                return Err("malformed index: document IDs are not strictly increasing".to_owned());
            }
            previous_doc_id = Some(doc_id);
            total_length = total_length
                .checked_add(u64::from(length))
                .ok_or_else(|| "malformed index: total document length overflow".to_owned())?;
            document_lengths.insert(doc_id, length);
            documents.push(DocumentStats { doc_id, length });
        }
        if usize::try_from(term_count)
            .ok()
            .is_none_or(|count| count > reader.remaining() / 13)
        {
            return Err("malformed index: term count exceeds the remaining segment".to_owned());
        }

        let mut terms = BTreeMap::new();
        let mut previous_term: Option<String> = None;
        for _ in 0..term_count {
            let term_len = usize::try_from(reader.read_u32()?).map_err(|_| {
                "malformed index: term length does not fit this platform".to_owned()
            })?;
            if term_len == 0 || term_len > reader.remaining() {
                return Err("malformed index: invalid or truncated term length".to_owned());
            }
            let term = std::str::from_utf8(reader.take(term_len)?)
                .map_err(|_| "malformed index: term is not valid UTF-8".to_owned())?
                .to_owned();
            if tokenize(&term) != [term.clone()] {
                return Err("malformed index: term is not canonical".to_owned());
            }
            if previous_term
                .as_ref()
                .is_some_and(|previous| term <= *previous)
            {
                return Err("malformed index: terms are not strictly increasing".to_owned());
            }
            previous_term = Some(term.clone());

            let posting_count = usize::try_from(reader.read_u32()?).map_err(|_| {
                "malformed index: posting count does not fit this platform".to_owned()
            })?;
            let block_count = usize::try_from(reader.read_u32()?).map_err(|_| {
                "malformed index: block count does not fit this platform".to_owned()
            })?;
            let expected_blocks = posting_count.div_ceil(BLOCK_SIZE);
            if posting_count == 0 || block_count != expected_blocks {
                return Err("malformed index: invalid posting or block count".to_owned());
            }
            let minimum_metadata = block_count
                .checked_mul(16)
                .ok_or_else(|| "malformed index: block metadata length overflow".to_owned())?;
            let minimum_payload = posting_count
                .checked_mul(2)
                .ok_or_else(|| "malformed index: posting payload length overflow".to_owned())?;
            let minimum_term_length = minimum_metadata
                .checked_add(minimum_payload)
                .ok_or_else(|| "malformed index: term length overflow".to_owned())?;
            if minimum_term_length > reader.remaining() {
                return Err(
                    "malformed index: posting counts exceed the remaining segment".to_owned(),
                );
            }

            let mut postings = Vec::with_capacity(posting_count);
            let mut blocks = Vec::with_capacity(block_count);
            for block_index in 0..block_count {
                let len = reader.read_u32()?;
                let max_tf = reader.read_u32()?;
                let min_doc_len = reader.read_u32()?;
                let payload_len = usize::try_from(reader.read_u32()?).map_err(|_| {
                    "malformed index: block length does not fit this platform".to_owned()
                })?;
                let expected_len = if block_index + 1 == block_count {
                    posting_count
                        .checked_sub(block_index.checked_mul(BLOCK_SIZE).ok_or_else(|| {
                            "malformed index: posting block offset overflow".to_owned()
                        })?)
                        .ok_or_else(|| {
                            "malformed index: posting block offset overflow".to_owned()
                        })?
                } else {
                    BLOCK_SIZE
                };
                if usize::try_from(len).ok() != Some(expected_len) || max_tf == 0 {
                    return Err("malformed index: invalid posting block metadata".to_owned());
                }
                let payload = reader.take(payload_len)?;
                let posting_start = postings.len();
                let mut payload_reader = Reader::new(payload);
                let mut previous_id = 0u32;
                let mut observed_max_tf = 0u32;
                let mut observed_min_len = u32::MAX;
                for position in 0..expected_len {
                    let delta = payload_reader.read_varint()?;
                    let term_frequency = payload_reader.read_varint()?;
                    if term_frequency == 0 {
                        return Err("malformed index: zero term frequency".to_owned());
                    }
                    let doc_id = if position == 0 {
                        delta
                    } else {
                        if delta == 0 {
                            return Err("malformed index: posting IDs are not strictly increasing"
                                .to_owned());
                        }
                        previous_id.checked_add(delta).ok_or_else(|| {
                            "malformed index: delta-coded document ID overflow".to_owned()
                        })?
                    };
                    if !document_lengths.contains_key(&doc_id) {
                        return Err(
                            "malformed index: posting references an unknown document".to_owned()
                        );
                    }
                    if postings
                        .last()
                        .is_some_and(|previous: &Posting| doc_id <= previous.doc_id)
                    {
                        return Err(
                            "malformed index: posting IDs are not strictly increasing".to_owned()
                        );
                    }
                    observed_max_tf = observed_max_tf.max(term_frequency);
                    observed_min_len = observed_min_len.min(document_lengths[&doc_id]);
                    postings.push(Posting {
                        doc_id,
                        term_frequency,
                    });
                    previous_id = doc_id;
                }
                if payload_reader.remaining() != 0 {
                    return Err("malformed index: trailing bytes in posting block".to_owned());
                }
                if observed_max_tf != max_tf || observed_min_len != min_doc_len {
                    return Err(
                        "malformed index: posting block bound metadata is incorrect".to_owned()
                    );
                }
                blocks.push(PostingBlock {
                    start: u32::try_from(posting_start)
                        .map_err(|_| "malformed index: posting offset overflow".to_owned())?,
                    len,
                    max_tf,
                    min_doc_len,
                });
            }
            if postings.len() != posting_count {
                return Err("malformed index: posting count does not match block data".to_owned());
            }
            terms.insert(
                term.clone(),
                TermPostings {
                    term,
                    postings,
                    blocks,
                },
            );
        }
        if reader.remaining() != 0 {
            return Err("malformed index: trailing bytes after segment".to_owned());
        }
        let average_document_length = if document_count == 0 {
            0.0
        } else {
            total_length as f64 / f64::from(document_count)
        };
        let segment = Self {
            documents,
            terms,
            average_document_length,
        };
        validate_segment(&segment).map_err(|error| format!("malformed index: {error}"))?;
        Ok(segment)
    }

    pub fn doc_count(&self) -> u32 {
        u32::try_from(self.documents.len()).unwrap_or(u32::MAX)
    }

    pub fn document_length(&self, doc_id: u32) -> Option<u32> {
        self.documents
            .binary_search_by_key(&doc_id, |document| document.doc_id)
            .ok()
            .map(|index| self.documents[index].length)
    }
}

pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() {
            current.push(char::from(byte.to_ascii_lowercase()));
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn validate_segment(segment: &Segment) -> Result<(), String> {
    let mut previous_document_id = None;
    let mut total_length = 0u64;
    for document in &segment.documents {
        if previous_document_id.is_some_and(|previous| document.doc_id <= previous) {
            return Err("document IDs are not strictly increasing".to_owned());
        }
        previous_document_id = Some(document.doc_id);
        total_length = total_length
            .checked_add(u64::from(document.length))
            .ok_or_else(|| "total document length overflow".to_owned())?;
    }
    let expected_average = if segment.documents.is_empty() {
        0.0
    } else {
        total_length as f64 / segment.documents.len() as f64
    };
    if !segment.average_document_length.is_finite()
        || (segment.average_document_length - expected_average).abs()
            > f64::EPSILON * expected_average.max(1.0)
    {
        return Err("average document length is inconsistent with document statistics".to_owned());
    }

    let lengths: BTreeMap<u32, u32> = segment
        .documents
        .iter()
        .map(|document| (document.doc_id, document.length))
        .collect();
    let mut indexed_lengths = BTreeMap::<u32, u64>::new();
    let mut previous_term: Option<&str> = None;
    for (key, term) in &segment.terms {
        if key != &term.term || tokenize(key) != [key.clone()] {
            return Err("term key is inconsistent or noncanonical".to_owned());
        }
        if previous_term.is_some_and(|previous| key.as_str() <= previous) {
            return Err("terms are not strictly increasing".to_owned());
        }
        previous_term = Some(key);
        if term.postings.is_empty() || term.blocks.len() != term.postings.len().div_ceil(BLOCK_SIZE)
        {
            return Err("term has an invalid posting or block count".to_owned());
        }
        let mut previous_doc_id = None;
        for posting in &term.postings {
            if posting.term_frequency == 0 || !lengths.contains_key(&posting.doc_id) {
                return Err("posting has an invalid frequency or document ID".to_owned());
            }
            let indexed_length = indexed_lengths.entry(posting.doc_id).or_default();
            *indexed_length = indexed_length
                .checked_add(u64::from(posting.term_frequency))
                .ok_or_else(|| "document term-frequency total overflow".to_owned())?;
            if previous_doc_id.is_some_and(|previous| posting.doc_id <= previous) {
                return Err("posting IDs are not strictly increasing".to_owned());
            }
            previous_doc_id = Some(posting.doc_id);
        }
        for (block_index, block) in term.blocks.iter().enumerate() {
            let expected_start = block_index
                .checked_mul(BLOCK_SIZE)
                .ok_or_else(|| "posting block offset overflow".to_owned())?;
            let expected_len = (term.postings.len() - expected_start).min(BLOCK_SIZE);
            let start = usize::try_from(block.start)
                .map_err(|_| "posting block offset does not fit this platform".to_owned())?;
            let len = usize::try_from(block.len)
                .map_err(|_| "posting block length does not fit this platform".to_owned())?;
            if start != expected_start || len != expected_len || len == 0 {
                return Err("posting block ranges are invalid".to_owned());
            }
            let end = start
                .checked_add(len)
                .ok_or_else(|| "posting block range overflow".to_owned())?;
            let block_postings = term
                .postings
                .get(start..end)
                .ok_or_else(|| "posting block range is outside the posting list".to_owned())?;
            let observed_max = block_postings
                .iter()
                .map(|posting| posting.term_frequency)
                .max()
                .ok_or_else(|| "posting block is empty".to_owned())?;
            let observed_min_len = block_postings
                .iter()
                .map(|posting| lengths[&posting.doc_id])
                .min()
                .ok_or_else(|| "posting block is empty".to_owned())?;
            if block.max_tf != observed_max || block.min_doc_len != observed_min_len {
                return Err("posting block bounds are incorrect".to_owned());
            }
        }
    }
    for document in &segment.documents {
        if indexed_lengths.get(&document.doc_id).copied().unwrap_or(0) != u64::from(document.length)
        {
            return Err("document length is inconsistent with posting frequencies".to_owned());
        }
    }
    Ok(())
}

fn encode_varint(mut value: u32, output: &mut Vec<u8>) {
    while value >= 0x80 {
        output.push((value as u8) | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.offset)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], String> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(|| "malformed index: file offset overflow".to_owned())?;
        if end > self.bytes.len() {
            return Err("malformed index: truncated segment".to_owned());
        }
        let value = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(value)
    }

    fn read_u16(&mut self) -> Result<u16, String> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_varint(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for byte_index in 0..5 {
            let byte = *self
                .take(1)?
                .first()
                .ok_or_else(|| "malformed index: truncated varint".to_owned())?;
            if byte_index == 4 && byte & 0xf0 != 0 {
                return Err("malformed index: varint exceeds 32 bits".to_owned());
            }
            value |= u32::from(byte & 0x7f) << (byte_index * 7);
            if byte & 0x80 == 0 {
                if byte_index > 0 && byte == 0 {
                    return Err("malformed index: noncanonical varint".to_owned());
                }
                return Ok(value);
            }
        }
        Err("malformed index: unterminated varint".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_path() -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be after the epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "blockmax-segment-{}-{nonce}.idx",
            std::process::id()
        ))
    }

    #[test]
    fn segment_round_trip_preserves_lengths_postings_and_bounds() {
        let segment = Segment::build(&[
            DocumentInput {
                id: 8,
                text: "Rust RUST search!".to_owned(),
            },
            DocumentInput {
                id: 2,
                text: "search systems".to_owned(),
            },
            DocumentInput {
                id: 5,
                text: String::new(),
            },
        ])
        .expect("documents should index");
        assert_eq!(tokenize("Straße A_B 42"), ["stra", "e", "a", "b", "42"]);
        assert_eq!(segment.average_document_length, 5.0 / 3.0);
        let path = temporary_path();
        segment.write_to(&path).expect("segment should write");
        let decoded = Segment::read_from(&path).expect("segment should decode");
        fs::remove_file(path).expect("temporary segment should be removed");
        assert_eq!(decoded, segment);
        assert_eq!(decoded.document_length(5), Some(0));
        assert_eq!(decoded.terms["rust"].postings[0].term_frequency, 2);
        assert_eq!(decoded.terms["rust"].blocks[0].max_tf, 2);
    }

    #[test]
    fn malformed_versions_and_duplicate_ids_are_rejected() {
        let duplicate = [
            DocumentInput {
                id: 1,
                text: "a".to_owned(),
            },
            DocumentInput {
                id: 1,
                text: "b".to_owned(),
            },
        ];
        assert!(Segment::build(&duplicate).is_err());

        let segment = Segment::build(&[]).expect("empty segment is valid");
        let path = temporary_path();
        segment.write_to(&path).expect("segment should write");
        let mut bytes = fs::read(&path).expect("segment should be readable");
        fs::remove_file(path).expect("temporary segment should be removed");
        bytes[4] = 2;
        assert!(Segment::decode(&bytes)
            .unwrap_err()
            .contains("unsupported segment version"));
        assert!(Segment::decode(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn inconsistent_document_lengths_are_rejected_before_persistence() {
        let mut segment = Segment::build(&[DocumentInput {
            id: 4,
            text: "alpha beta".to_owned(),
        }])
        .expect("document should index");
        let term = segment.terms.get_mut("alpha").expect("term should exist");
        term.postings[0].term_frequency = 2;
        term.blocks[0].max_tf = 2;

        assert!(segment.write_to(temporary_path()).is_err());
    }
}
