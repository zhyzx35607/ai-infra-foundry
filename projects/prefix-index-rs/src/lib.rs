use memmap2::Mmap;
use serde::Serialize;
use std::{fs::File, io::{self, Write}, path::Path};

const MAGIC: &[u8; 8] = b"PFXIDX01";
const VERSION: u32 = 1;
const HEADER: usize = 40;
const MAX_TERMS: usize = 10_000_000;
const MAX_TERM_BYTES: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicatePolicy { Reject, Merge }

#[derive(Clone, Debug)]
pub struct BuildOptions { pub lowercase: bool, pub duplicates: DuplicatePolicy }
impl Default for BuildOptions {
    fn default() -> Self { Self { lowercase: false, duplicates: DuplicatePolicy::Merge } }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Hit { pub term: String, pub ids: Vec<u64> }

#[derive(Debug)]
pub enum Error { Io(io::Error), Invalid(&'static str), Duplicate(String), TooLarge }
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Self::Io(e) => write!(f, "{e}"), Self::Invalid(s) => write!(f, "invalid index: {s}"), Self::Duplicate(s) => write!(f, "duplicate term: {s}"), Self::TooLarge => f.write_str("index exceeds format limits") }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error { fn from(e: io::Error) -> Self { Self::Io(e) } }

fn checksum(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes { hash ^= u64::from(*byte); hash = hash.wrapping_mul(0x100000001b3); }
    hash
}
fn push_u32(out: &mut Vec<u8>, value: usize) -> Result<(), Error> {
    out.extend_from_slice(&u32::try_from(value).map_err(|_| Error::TooLarge)?.to_le_bytes()); Ok(())
}
fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let part = bytes.get(offset..offset + 4).ok_or(Error::Invalid("truncated integer"))?;
    Ok(u32::from_le_bytes(part.try_into().map_err(|_| Error::Invalid("integer"))?))
}
fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    let part = bytes.get(offset..offset + 8).ok_or(Error::Invalid("truncated integer"))?;
    Ok(u64::from_le_bytes(part.try_into().map_err(|_| Error::Invalid("integer"))?))
}

/// Build a deterministic index from (term, document ID) pairs.
pub fn build<I, S>(records: I, options: &BuildOptions) -> Result<Vec<u8>, Error>
where I: IntoIterator<Item = (S, u64)>, S: AsRef<str> {
    let mut sorted = std::collections::BTreeMap::<String, Vec<u64>>::new();
    for (raw, id) in records {
        let term = if options.lowercase { raw.as_ref().to_lowercase() } else { raw.as_ref().to_owned() };
        if term.is_empty() || term.len() > MAX_TERM_BYTES { return Err(Error::Invalid("term length out of bounds")); }
        if options.duplicates == DuplicatePolicy::Reject && sorted.contains_key(&term) { return Err(Error::Duplicate(term)); }
        sorted.entry(term).or_default().push(id);
        if sorted.len() > MAX_TERMS { return Err(Error::TooLarge); }
    }
    let mut terms = Vec::with_capacity(sorted.len());
    let mut postings = Vec::new();
    for (term, mut ids) in sorted {
        ids.sort_unstable(); ids.dedup();
        let start = postings.len(); postings.extend(ids);
        terms.push((term, start, postings.len() - start));
    }
    let mut out = vec![0; HEADER]; out[..8].copy_from_slice(MAGIC);
    out[8..12].copy_from_slice(&VERSION.to_le_bytes());
    out[12..16].copy_from_slice(&u32::try_from(terms.len()).map_err(|_| Error::TooLarge)?.to_le_bytes());
    out[16..24].copy_from_slice(&u64::try_from(postings.len()).map_err(|_| Error::TooLarge)?.to_le_bytes());
    for (term, start, count) in terms {
        push_u32(&mut out, term.len())?; out.extend_from_slice(term.as_bytes());
        out.extend_from_slice(&u64::try_from(start).map_err(|_| Error::TooLarge)?.to_le_bytes());
        out.extend_from_slice(&u64::try_from(count).map_err(|_| Error::TooLarge)?.to_le_bytes());
    }
    for id in postings { out.extend_from_slice(&id.to_le_bytes()); }
    let digest = checksum(&out[HEADER..]); out[24..32].copy_from_slice(&digest.to_le_bytes());
    let total = u64::try_from(out.len()).map_err(|_| Error::TooLarge)?; out[32..40].copy_from_slice(&total.to_le_bytes());
    Ok(out)
}

pub fn build_file<I, S>(path: impl AsRef<Path>, records: I, options: &BuildOptions) -> Result<(), Error>
where I: IntoIterator<Item = (S, u64)>, S: AsRef<str> {
    let bytes = build(records, options)?;
    let mut file = File::create(path)?; file.write_all(&bytes)?; file.sync_all()?; Ok(())
}

#[derive(Clone, Debug, Serialize)]
pub struct Info { pub version: u32, pub terms: usize, pub postings: usize, pub bytes: usize, pub checksum: String }

pub struct Index { map: Mmap, terms: Vec<(usize, usize, usize, usize)>, postings_offset: usize, info: Info }
impl Index {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let file = File::open(path)?;
        // The mapping is read-only and remains valid for the lifetime of Index.
        let map = unsafe { Mmap::map(&file)? };
        Self::from_map(map)
    }
    fn from_map(map: Mmap) -> Result<Self, Error> {
        let bytes: &[u8] = &map;
        if bytes.len() < HEADER || bytes.get(..8) != Some(MAGIC.as_slice()) { return Err(Error::Invalid("header or magic")); }
        let version = read_u32(bytes, 8)?; if version != VERSION { return Err(Error::Invalid("unsupported version")); }
        let count = read_u32(bytes, 12)? as usize; let posting_count = usize::try_from(read_u64(bytes, 16)?).map_err(|_| Error::TooLarge)?;
        if count > MAX_TERMS || read_u64(bytes, 32)? != bytes.len() as u64 { return Err(Error::Invalid("header bounds")); }
        let expected_hash = read_u64(bytes, 24)?; if checksum(&bytes[HEADER..]) != expected_hash { return Err(Error::Invalid("checksum mismatch")); }
        let mut terms = Vec::with_capacity(count); let mut cursor = HEADER; let mut previous: Option<&[u8]> = None;
        for _ in 0..count {
            let len = read_u32(bytes, cursor)? as usize; cursor += 4;
            if len == 0 || len > MAX_TERM_BYTES { return Err(Error::Invalid("term length")); }
            let term_start = cursor; let term_end = cursor.checked_add(len).ok_or(Error::TooLarge)?;
            let term = bytes.get(term_start..term_end).ok_or(Error::Invalid("truncated term"))?;
            std::str::from_utf8(term).map_err(|_| Error::Invalid("term is not UTF-8"))?;
            if previous.is_some_and(|p| p >= term) { return Err(Error::Invalid("terms are not strictly sorted")); }
            previous = Some(term); cursor = term_end;
            let start = usize::try_from(read_u64(bytes, cursor)?).map_err(|_| Error::TooLarge)?; cursor += 8;
            let amount = usize::try_from(read_u64(bytes, cursor)?).map_err(|_| Error::TooLarge)?; cursor += 8;
            if start.checked_add(amount).is_none_or(|end| end > posting_count) { return Err(Error::Invalid("posting range")); }
            terms.push((term_start, len, start, amount));
        }
        let postings_offset = cursor;
        if posting_count.checked_mul(8).and_then(|size| cursor.checked_add(size)) != Some(bytes.len()) { return Err(Error::Invalid("posting section size")); }
        let info = Info { version, terms: count, postings: posting_count, bytes: bytes.len(), checksum: format!("{expected_hash:016x}") };
        Ok(Self { map, terms, postings_offset, info })
    }
    pub fn info(&self) -> &Info { &self.info }
    pub fn query(&self, prefix: &str, limit: usize, max_terms: usize) -> Result<Vec<Hit>, Error> {
        if prefix.len() > MAX_TERM_BYTES { return Err(Error::Invalid("prefix length")); }
        if limit == 0 || max_terms == 0 { return Ok(Vec::new()); }
        let bytes: &[u8] = &self.map;
        let first = self.terms.partition_point(|(start, len, _, _)| &bytes[*start..*start + *len] < prefix.as_bytes());
        let mut hits = Vec::new();
        for &(start, len, posting_start, count) in self.terms.iter().skip(first).take(max_terms) {
            let term_bytes = &bytes[start..start + len]; if !term_bytes.starts_with(prefix.as_bytes()) { break; }
            let mut ids = Vec::with_capacity(count);
            for index in posting_start..posting_start + count {
                let offset = self.postings_offset + index * 8; ids.push(read_u64(bytes, offset)?);
            }
            hits.push(Hit { term: std::str::from_utf8(term_bytes).map_err(|_| Error::Invalid("term is not UTF-8"))?.to_owned(), ids });
            if hits.len() >= limit { break; }
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    fn temp_file() -> std::path::PathBuf { std::env::temp_dir().join(format!("prefix-index-{}-{}.idx", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos())) }
    #[test]
    fn deterministic_mmap_queries_match_scan_and_bound_ranges() {
        let records = vec![("apple", 9), ("app", 4), ("apple", 2), ("apply", 7), ("banana", 3)];
        let options = BuildOptions::default(); let first = build(records.clone(), &options).unwrap(); let second = build(records.clone(), &options).unwrap(); assert_eq!(first, second);
        let path = temp_file(); std::fs::write(&path, first).unwrap(); let index = Index::open(&path).unwrap();
        let expected: Vec<_> = [("app", vec![4]), ("apple", vec![2, 9]), ("apply", vec![7])].into_iter().map(|(term, ids)| Hit { term: term.into(), ids }).collect();
        assert_eq!(index.query("app", 10, 10).unwrap(), expected);
        assert_eq!(index.query("app", 1, 10).unwrap(), expected[..1]);
        assert_eq!(index.query("app", 10, 2).unwrap(), expected[..2]);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn normalization_duplicate_rejection_and_integrity_are_enforced() {
        let options = BuildOptions { lowercase: true, duplicates: DuplicatePolicy::Merge };
        assert!(build([("A", 1), ("a", 2)], &options).is_ok());
        let reject = BuildOptions { duplicates: DuplicatePolicy::Reject, ..options };
        assert!(matches!(build([("A", 1), ("A", 2)], &reject), Err(Error::Duplicate(_))));
        let mut corrupt = build([("x", 1)], &BuildOptions::default()).unwrap(); *corrupt.last_mut().unwrap() ^= 1;
        let path = temp_file(); std::fs::write(&path, corrupt).unwrap(); assert!(Index::open(&path).is_err()); std::fs::remove_file(path).unwrap();
    }
}
