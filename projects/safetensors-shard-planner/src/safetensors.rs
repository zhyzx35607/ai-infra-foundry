use memmap2::{Mmap, MmapOptions};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Maximum JSON header size accepted by the reader.
pub const MAX_HEADER_SIZE: u64 = 100 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DType {
    Bool,
    U8,
    I8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F16,
    BF16,
    F32,
    F64,
    F8E4M3,
    F8E5M2,
}

impl DType {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "BOOL" => Some(Self::Bool),
            "U8" => Some(Self::U8),
            "I8" => Some(Self::I8),
            "I16" => Some(Self::I16),
            "U16" => Some(Self::U16),
            "I32" => Some(Self::I32),
            "U32" => Some(Self::U32),
            "I64" => Some(Self::I64),
            "U64" => Some(Self::U64),
            "F16" => Some(Self::F16),
            "BF16" => Some(Self::BF16),
            "F32" => Some(Self::F32),
            "F64" => Some(Self::F64),
            "F8_E4M3" => Some(Self::F8E4M3),
            "F8_E5M2" => Some(Self::F8E5M2),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "BOOL",
            Self::U8 => "U8",
            Self::I8 => "I8",
            Self::I16 => "I16",
            Self::U16 => "U16",
            Self::I32 => "I32",
            Self::U32 => "U32",
            Self::I64 => "I64",
            Self::U64 => "U64",
            Self::F16 => "F16",
            Self::BF16 => "BF16",
            Self::F32 => "F32",
            Self::F64 => "F64",
            Self::F8E4M3 => "F8_E4M3",
            Self::F8E5M2 => "F8_E5M2",
        }
    }

    pub fn byte_width(self) -> u64 {
        match self {
            Self::Bool | Self::U8 | Self::I8 | Self::F8E4M3 | Self::F8E5M2 => 1,
            Self::I16 | Self::U16 | Self::F16 | Self::BF16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 => 8,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TensorInfo {
    pub name: String,
    pub dtype: DType,
    pub shape: Vec<u64>,
    pub data_offsets: Range<usize>,
}

/// A validated safetensors file with payload ranges backed by a memory map.
///
/// The file must not be modified or truncated while this reader is alive. The
/// tensor byte slices borrow directly from the mapped file and do not copy the
/// payload.
pub struct SafeTensors {
    path: PathBuf,
    map: Mmap,
    payload_start: usize,
    tensors: BTreeMap<String, TensorInfo>,
    metadata: BTreeMap<String, String>,
}

impl SafeTensors {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref().to_path_buf();
        let mut file = File::open(&path).map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
        let file_len = file
            .metadata()
            .map_err(|source| Error::Io {
                path: path.clone(),
                source,
            })?
            .len();

        if file_len < 8 {
            return Err(Error::Format(format!(
                "file is truncated before the 8-byte header length prefix ({} bytes available)",
                file_len
            )));
        }

        let mut prefix = [0; 8];
        file.read_exact(&mut prefix).map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
        let header_len = u64::from_le_bytes(prefix);
        if header_len > MAX_HEADER_SIZE {
            return Err(Error::Format(format!(
                "header length {header_len} exceeds the {MAX_HEADER_SIZE}-byte limit"
            )));
        }
        if header_len == 0 || header_len % 8 != 0 {
            return Err(Error::Format(format!(
                "header length must be a non-zero multiple of 8 bytes, got {header_len}"
            )));
        }
        let header_len_usize = usize::try_from(header_len)
            .map_err(|_| Error::Format("header length does not fit this platform".into()))?;
        let payload_start_u64 = 8u64
            .checked_add(header_len)
            .ok_or_else(|| Error::Format("header length overflows file offsets".into()))?;
        if payload_start_u64 > file_len {
            return Err(Error::Format(format!(
                "header declares {header_len} bytes but only {} bytes remain",
                file_len - 8
            )));
        }
        let payload_start = usize::try_from(payload_start_u64)
            .map_err(|_| Error::Format("payload start does not fit this platform".into()))?;

        let mut header = vec![0; header_len_usize];
        file.read_exact(&mut header).map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
        if header.first() != Some(&b'{') {
            return Err(Error::Format(
                "header must begin with an opening brace".into(),
            ));
        }
        let entries: HeaderEntries = serde_json::from_slice(&header)
            .map_err(|error| Error::Format(format!("invalid JSON header: {error}")))?;

        let mut tensors = BTreeMap::new();
        let mut metadata = BTreeMap::new();
        let mut ranges = Vec::new();
        for (name, value) in entries {
            if name == "__metadata__" {
                metadata = parse_metadata(value)?;
                continue;
            }
            let tensor = parse_tensor(&name, value)?;
            ranges.push((
                tensor.data_offsets.start,
                tensor.data_offsets.end,
                name.clone(),
            ));
            tensors.insert(name, tensor);
        }

        let payload_len = file_len - payload_start_u64;
        validate_ranges(&mut ranges, payload_len)?;

        // SAFETY: the file is opened read-only and the returned API documents
        // that callers must not mutate or truncate it while the map is alive.
        let map = unsafe { MmapOptions::new().map(&file) }.map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
        if map.len() as u64 != file_len {
            return Err(Error::Format(
                "file size changed while the header was being validated".into(),
            ));
        }

        Ok(Self {
            path,
            map,
            payload_start,
            tensors,
            metadata,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file_len(&self) -> u64 {
        self.map.len() as u64
    }

    pub fn tensor_names(&self) -> impl Iterator<Item = &str> {
        self.tensors.keys().map(String::as_str)
    }

    pub fn tensor_info(&self, name: &str) -> Option<&TensorInfo> {
        self.tensors.get(name)
    }

    pub fn tensor_bytes(&self, name: &str) -> Option<&[u8]> {
        let info = self.tensors.get(name)?;
        let start = self.payload_start.checked_add(info.data_offsets.start)?;
        let end = self.payload_start.checked_add(info.data_offsets.end)?;
        self.map.get(start..end)
    }

    pub fn metadata(&self) -> &BTreeMap<String, String> {
        &self.metadata
    }

    pub fn mapped_file_bytes(&self) -> &[u8] {
        &self.map
    }
}

#[derive(Debug)]
pub enum Error {
    Io { path: PathBuf, source: io::Error },
    Format(String),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Format(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Format(_) => None,
        }
    }
}

fn parse_metadata(value: Value) -> Result<BTreeMap<String, String>, Error> {
    let object = value
        .as_object()
        .ok_or_else(|| Error::Format("__metadata__ must be a JSON object".into()))?;
    let mut metadata = BTreeMap::new();
    for (key, value) in object {
        let value = value
            .as_str()
            .ok_or_else(|| Error::Format(format!("metadata value for {key:?} must be a string")))?;
        metadata.insert(key.clone(), value.to_owned());
    }
    Ok(metadata)
}

fn parse_tensor(name: &str, value: Value) -> Result<TensorInfo, Error> {
    let object = value
        .as_object()
        .ok_or_else(|| Error::Format(format!("tensor {name:?} must be a JSON object")))?;
    if object.len() != 3
        || !object.contains_key("dtype")
        || !object.contains_key("shape")
        || !object.contains_key("data_offsets")
    {
        return Err(Error::Format(format!(
            "tensor {name:?} must contain exactly dtype, shape, and data_offsets"
        )));
    }

    let dtype_name = object["dtype"]
        .as_str()
        .ok_or_else(|| Error::Format(format!("tensor {name:?} dtype must be a string")))?;
    let dtype = DType::parse(dtype_name).ok_or_else(|| {
        Error::Format(format!(
            "tensor {name:?} has unsupported dtype {dtype_name:?}"
        ))
    })?;

    let shape_value = object["shape"]
        .as_array()
        .ok_or_else(|| Error::Format(format!("tensor {name:?} shape must be an array")))?;
    let mut shape = Vec::with_capacity(shape_value.len());
    for dimension in shape_value {
        let dimension = dimension.as_u64().ok_or_else(|| {
            Error::Format(format!(
                "tensor {name:?} shape dimensions must be non-negative integers"
            ))
        })?;
        shape.push(dimension);
    }

    let offsets = object["data_offsets"]
        .as_array()
        .ok_or_else(|| Error::Format(format!("tensor {name:?} data_offsets must be an array")))?;
    if offsets.len() != 2 {
        return Err(Error::Format(format!(
            "tensor {name:?} data_offsets must contain exactly two integers"
        )));
    }
    let start = offsets[0].as_u64().ok_or_else(|| {
        Error::Format(format!(
            "tensor {name:?} start offset must be a non-negative integer"
        ))
    })?;
    let end = offsets[1].as_u64().ok_or_else(|| {
        Error::Format(format!(
            "tensor {name:?} end offset must be a non-negative integer"
        ))
    })?;
    if start > end {
        return Err(Error::Format(format!(
            "tensor {name:?} has a reversed range {start}..{end}"
        )));
    }

    let elements = shape.iter().try_fold(1u64, |count, &dimension| {
        count
            .checked_mul(dimension)
            .ok_or_else(|| Error::Format(format!("tensor {name:?} shape product overflows u64")))
    })?;
    let expected_bytes = elements
        .checked_mul(dtype.byte_width())
        .ok_or_else(|| Error::Format(format!("tensor {name:?} byte size overflows u64")))?;
    let actual_bytes = end - start;
    if actual_bytes != expected_bytes {
        return Err(Error::Format(format!(
            "tensor {name:?} range has {actual_bytes} bytes but dtype {} and shape {:?} require {expected_bytes}",
            dtype.as_str(), shape
        )));
    }

    let start = usize::try_from(start).map_err(|_| {
        Error::Format(format!(
            "tensor {name:?} start offset does not fit this platform"
        ))
    })?;
    let end = usize::try_from(end).map_err(|_| {
        Error::Format(format!(
            "tensor {name:?} end offset does not fit this platform"
        ))
    })?;
    Ok(TensorInfo {
        name: name.to_owned(),
        dtype,
        shape,
        data_offsets: start..end,
    })
}

fn validate_ranges(ranges: &mut [(usize, usize, String)], payload_len: u64) -> Result<(), Error> {
    let payload_len = usize::try_from(payload_len)
        .map_err(|_| Error::Format("payload length does not fit this platform".into()))?;
    ranges.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    let mut cursor = 0usize;
    for (start, end, name) in ranges.iter() {
        if *end > payload_len {
            return Err(Error::Format(format!(
                "tensor {name:?} range {start}..{end} exceeds payload length {payload_len}"
            )));
        }
        if start == end {
            continue;
        }
        if *start < cursor {
            return Err(Error::Format(format!(
                "tensor {name:?} range {start}..{end} overlaps the preceding tensor"
            )));
        }
        if *start > cursor {
            return Err(Error::Format(format!(
                "unclaimed payload bytes at offsets {cursor}..{start}"
            )));
        }
        cursor = *end;
    }
    if cursor != payload_len {
        return Err(Error::Format(format!(
            "unclaimed trailing payload bytes at offsets {cursor}..{payload_len}"
        )));
    }
    Ok(())
}

// Deserialize the top-level object as entries so duplicate JSON keys are not
// silently overwritten by serde_json's Value map representation.
impl<'de> Deserialize<'de> for HeaderEntries {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct EntriesVisitor;

        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = HeaderEntries;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object containing tensor entries")
            }

            fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut entries = Vec::new();
                let mut names = std::collections::HashSet::new();
                while let Some((name, value)) = access.next_entry::<String, Value>()? {
                    if !names.insert(name.clone()) {
                        return Err(serde::de::Error::custom(format!(
                            "duplicate header key {name:?}"
                        )));
                    }
                    entries.push((name, value));
                }
                Ok(HeaderEntries(entries))
            }
        }

        deserializer.deserialize_map(EntriesVisitor)
    }
}

struct HeaderEntries(Vec<(String, Value)>);

impl IntoIterator for HeaderEntries {
    type Item = (String, Value);
    type IntoIter = std::vec::IntoIter<Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::{Error, SafeTensors};
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_FILE: AtomicUsize = AtomicUsize::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(header: &str, payload: &[u8]) -> Self {
            let header = padded_header(header);
            let sequence = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
                "safetensors-reader-{}-{sequence}.safetensors",
                std::process::id()
            ));
            let mut file = File::create(&path).unwrap();
            file.write_all(&(header.len() as u64).to_le_bytes())
                .unwrap();
            file.write_all(&header).unwrap();
            file.write_all(payload).unwrap();
            Self(path)
        }

        fn truncated(header: &str) -> Self {
            let header = padded_header(header);
            let sequence = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!(
                "safetensors-reader-{}-{sequence}.safetensors",
                std::process::id()
            ));
            let mut file = File::create(&path).unwrap();
            file.write_all(&(header.len() as u64).to_le_bytes())
                .unwrap();
            file.write_all(&header).unwrap();
            Self(path)
        }
    }

    fn padded_header(header: &str) -> Vec<u8> {
        let mut bytes = header.as_bytes().to_vec();
        let aligned_len = bytes.len().div_ceil(8) * 8;
        bytes.resize(aligned_len, b' ');
        bytes
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn validates_ranges_and_returns_borrowed_payload_bytes() {
        let header = r#"{"weight":{"dtype":"U8","shape":[3],"data_offsets":[0,3]}}"#;
        let fixture = Fixture::new(header, &[4, 5, 6]);
        let tensors = SafeTensors::open(&fixture.0).unwrap();
        let view = tensors.tensor_bytes("weight").unwrap();
        assert_eq!(view, &[4, 5, 6]);
        let header_len = padded_header(header).len();
        assert_eq!(
            view.as_ptr(),
            tensors
                .mapped_file_bytes()
                .as_ptr()
                .wrapping_add(8 + header_len)
        );
        assert_eq!(tensors.file_len(), (8 + header_len + 3) as u64);
        assert_eq!(tensors.tensor_info("weight").unwrap().shape, vec![3]);
    }

    #[test]
    fn rejects_malformed_offsets_overlap_and_truncated_payload() {
        let malformed = Fixture::new(
            r#"{"weight":{"dtype":"U8","shape":[2],"data_offsets":[1,3]}}"#,
            &[1, 2, 3],
        );
        assert!(matches!(
            SafeTensors::open(&malformed.0),
            Err(Error::Format(_))
        ));

        let overlap = Fixture::new(
            r#"{"a":{"dtype":"U8","shape":[2],"data_offsets":[0,2]},"b":{"dtype":"U8","shape":[2],"data_offsets":[1,3]}}"#,
            &[1, 2, 3],
        );
        assert!(matches!(
            SafeTensors::open(&overlap.0),
            Err(Error::Format(_))
        ));

        let truncated =
            Fixture::truncated(r#"{"weight":{"dtype":"U8","shape":[2],"data_offsets":[0,2]}}"#);
        assert!(matches!(
            SafeTensors::open(&truncated.0),
            Err(Error::Format(_))
        ));
    }

    #[test]
    fn enforces_dtype_shape_and_complete_payload_coverage() {
        let bad_dtype = Fixture::new(
            r#"{"x":{"dtype":"MAGIC","shape":[1],"data_offsets":[0,1]}}"#,
            &[0],
        );
        assert!(matches!(
            SafeTensors::open(&bad_dtype.0),
            Err(Error::Format(_))
        ));

        let bad_shape = Fixture::new(
            r#"{"x":{"dtype":"F32","shape":[2],"data_offsets":[0,4]}}"#,
            &[0; 4],
        );
        assert!(matches!(
            SafeTensors::open(&bad_shape.0),
            Err(Error::Format(_))
        ));

        let trailing = Fixture::new("{}", &[0]);
        assert!(matches!(
            SafeTensors::open(&trailing.0),
            Err(Error::Format(_))
        ));
    }
}
