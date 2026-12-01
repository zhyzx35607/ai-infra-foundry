use serde::Serialize;
use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom};

const MAX_STRING: u64 = 64 * 1024 * 1024;
const MAX_ARRAY_ITEMS: u64 = 10_000_000;
const MAX_METADATA_ENTRIES: u64 = 1_000_000;

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_file_size: u64,
    pub max_metadata_entries: u64,
    pub max_nesting: usize,
    pub max_tensors: u64,
    pub max_string_bytes: u64,
    pub max_dimensions: u32,
    pub max_array_items: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_size: u64::MAX,
            max_metadata_entries: MAX_METADATA_ENTRIES,
            max_nesting: 32,
            max_tensors: MAX_ARRAY_ITEMS,
            max_string_bytes: MAX_STRING,
            max_dimensions: 4,
            max_array_items: MAX_ARRAY_ITEMS,
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Invalid(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Invalid(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Serialize)]
pub struct Report {
    pub version: u32,
    pub alignment: u32,
    pub architecture: Option<String>,
    pub metadata: Vec<Metadata>,
    pub tensors: Vec<Tensor>,
    pub total_storage_bytes: u64,
}
#[derive(Debug, Serialize)]
pub struct Metadata {
    pub key: String,
    pub value_type: u32,
    pub value: serde_json::Value,
}
#[derive(Debug, Serialize)]
pub struct Tensor {
    pub name: String,
    pub dimensions: Vec<u64>,
    pub ggml_type: u32,
    pub quantization: String,
    pub offset: u64,
    pub absolute_offset: u64,
    pub storage_bytes: u64,
}

struct Reader<R> {
    inner: R,
    pos: u64,
    len: u64,
}
impl<R: Read + Seek> Reader<R> {
    fn new(mut inner: R) -> Result<Self> {
        let len = inner.seek(SeekFrom::End(0))?;
        inner.seek(SeekFrom::Start(0))?;
        Ok(Self { inner, pos: 0, len })
    }
    fn bytes(&mut self, n: usize) -> Result<Vec<u8>> {
        let end = self
            .pos
            .checked_add(n as u64)
            .ok_or_else(|| Error::Invalid("file offset overflow".into()))?;
        if end > self.len {
            return Err(Error::Invalid(format!(
                "truncated file at byte {}: need {} bytes, file has {}",
                self.pos, n, self.len
            )));
        }
        let mut v = vec![0; n];
        self.inner.read_exact(&mut v)?;
        self.pos = end;
        Ok(v)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }
    fn string(&mut self, max_string_bytes: u64) -> Result<String> {
        let length_offset = self.pos;
        let n = self.u64()?;
        if n > max_string_bytes {
            return Err(Error::Invalid(format!(
                "string length {n} at byte {length_offset} exceeds limit {max_string_bytes}"
            )));
        }
        String::from_utf8(self.bytes(n as usize)?)
            .map_err(|_| Error::Invalid("invalid UTF-8 string".into()))
    }
    fn value(&mut self, ty: u32, depth: usize, limits: &Limits) -> Result<serde_json::Value> {
        if depth > limits.max_nesting {
            return Err(Error::Invalid(format!(
                "metadata array nesting exceeds {} at byte {}",
                limits.max_nesting, self.pos
            )));
        }
        macro_rules! num {
            ($t:ty, $n:expr) => {{
                <$t>::from_le_bytes(self.bytes($n)?.try_into().unwrap())
            }};
        }
        Ok(match ty {
            0 => num!(u8, 1).into(),
            1 => num!(i8, 1).into(),
            2 => num!(u16, 2).into(),
            3 => num!(i16, 2).into(),
            4 => num!(u32, 4).into(),
            5 => num!(i32, 4).into(),
            6 => {
                let x = f32::from_le_bytes(self.bytes(4)?.try_into().unwrap());
                if !x.is_finite() {
                    return Err(Error::Invalid("non-finite metadata float".into()));
                }
                serde_json::Number::from_f64(x as f64).unwrap().into()
            }
            7 => match num!(u8, 1) {
                0 => false.into(),
                1 => true.into(),
                _ => return Err(Error::Invalid("boolean metadata must be 0 or 1".into())),
            },
            8 => self.string(limits.max_string_bytes)?.into(),
            9 => {
                let elem = self.u32()?;
                if elem == 9 || elem > 12 {
                    return Err(Error::Invalid(
                        "invalid or nested metadata array element type".into(),
                    ));
                }
                let n = self.u64()?;
                let minimum_element_size = match elem {
                    0 | 1 | 7 => 1,
                    2 | 3 => 2,
                    4..=6 => 4,
                    8 => 8,
                    10..=12 => 8,
                    _ => unreachable!(),
                };
                if n > limits.max_array_items
                    || n.checked_mul(minimum_element_size)
                        .is_none_or(|bytes| bytes > self.len.saturating_sub(self.pos))
                {
                    return Err(Error::Invalid(format!(
                        "array length {n} at byte {} exceeds file bounds or limit {}",
                        self.pos, limits.max_array_items
                    )));
                }
                let mut a = Vec::with_capacity(n.min(1_000_000) as usize);
                for _ in 0..n {
                    a.push(self.value(elem, depth + 1, limits)?);
                }
                a.into()
            }
            10 => num!(u64, 8).into(),
            11 => num!(i64, 8).into(),
            12 => {
                let x = f64::from_le_bytes(self.bytes(8)?.try_into().unwrap());
                serde_json::Number::from_f64(x)
                    .ok_or_else(|| Error::Invalid("non-finite metadata float".into()))?
                    .into()
            }
            _ => return Err(Error::Invalid(format!("unknown metadata value type {ty}"))),
        })
    }
}

fn type_layout(ty: u32) -> Option<(u64, u64)> {
    Some(match ty {
        0 => (1, 1),
        1 => (1, 2),
        2 => (32, 18),
        3 => (32, 20),
        4 | 5 => return None,
        6 => (32, 22),
        7 => (32, 24),
        8 => (32, 34),
        9 => return None,
        10 => (256, 84),
        11 => (256, 110),
        12 => (256, 144),
        13 => (256, 176),
        14 => (256, 210),
        15 => (256, 292),
        16 => (256, 66),
        17 => (256, 74),
        18 => (256, 98),
        19 => (256, 50),
        20 => (32, 18),
        21 => (256, 110),
        22 => (256, 82),
        23 => (256, 136),
        24 => (1, 1),
        25 => (1, 2),
        26 => (1, 4),
        27 => (1, 8),
        28 => (1, 8),
        29 => (256, 56),
        30 => (1, 2),
        34 => (256, 54),
        35 => (256, 66),
        36 => (256, 74),
        37 => (256, 98),
        38 => (256, 50),
        39 => (256, 56),
        40 => (256, 54),
        41 => (256, 66),
        42 => (256, 74),
        43 => (256, 98),
        44 => (256, 50),
        45 => (256, 56),
        46 => (256, 54),
        47 => (256, 66),
        _ => return None,
    })
}

fn type_name(ty: u32) -> &'static str {
    match ty {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        6 => "Q5_0",
        7 => "Q5_1",
        8 => "Q8_0",
        10 => "Q2_K",
        11 => "Q3_K",
        12 => "Q4_K",
        13 => "Q5_K",
        14 => "Q6_K",
        15 => "Q8_K",
        16 => "IQ2_XXS",
        17 => "IQ2_XS",
        18 => "IQ3_XXS",
        19 => "IQ1_S",
        20 => "IQ4_NL",
        21 => "IQ3_S",
        22 => "IQ2_S",
        23 => "IQ4_XS",
        24 => "I8",
        25 => "I16",
        26 => "I32",
        27 => "I64",
        28 => "F64",
        29 => "IQ1_M",
        30 => "BF16",
        34 => "TQ1_0",
        35 => "TQ2_0",
        36 => "IQ4_NL_4_4",
        37 => "IQ4_NL_4_8",
        38 => "IQ4_NL_8_8",
        39 => "MXFP4",
        40 => "NVFP4",
        41 => "Q1_0",
        42 => "IQ1_S",
        43 => "IQ1_M",
        44 => "IQ2_XXS",
        45 => "IQ2_XS",
        46 => "IQ3_XXS",
        47 => "IQ3_S",
        _ => "UNKNOWN",
    }
}
pub fn inspect<R: Read + Seek>(source: R) -> Result<Report> {
    inspect_with_limits(source, &Limits::default())
}

pub fn inspect_with_limits<R: Read + Seek>(source: R, limits: &Limits) -> Result<Report> {
    let mut r = Reader::new(source)?;
    if r.len > limits.max_file_size {
        return Err(Error::Invalid(format!(
            "file size {} exceeds limit {}",
            r.len, limits.max_file_size
        )));
    }
    if r.bytes(4)? != b"GGUF" {
        return Err(Error::Invalid("invalid GGUF magic".into()));
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return Err(Error::Invalid(format!(
            "unsupported GGUF version {version}"
        )));
    }
    let tensor_count = r.u64()?;
    let metadata_count = r.u64()?;
    if tensor_count > limits.max_tensors || metadata_count > limits.max_metadata_entries {
        return Err(Error::Invalid("header count exceeds safety limit".into()));
    }
    let mut metadata = Vec::with_capacity(metadata_count.min(100_000) as usize);
    let mut keys = HashSet::new();
    let mut alignment = 32u32;
    let mut architecture = None;
    for _ in 0..metadata_count {
        let key = r.string(limits.max_string_bytes)?;
        if !keys.insert(key.clone()) {
            return Err(Error::Invalid(format!("duplicate metadata key {key:?}")));
        }
        let ty = r.u32()?;
        let value = r.value(ty, 0, limits)?;
        if key == "general.alignment" {
            let a = value.as_u64().ok_or_else(|| {
                Error::Invalid("general.alignment must be an unsigned integer".into())
            })?;
            if a == 0 || a > u32::MAX as u64 || !a.is_power_of_two() {
                return Err(Error::Invalid(
                    "general.alignment must be a nonzero power of two".into(),
                ));
            }
            alignment = a as u32;
        }
        if key == "general.architecture" {
            architecture = value.as_str().map(str::to_owned);
        }
        metadata.push(Metadata {
            key,
            value_type: ty,
            value,
        });
    }
    let mut tensors = Vec::with_capacity(tensor_count.min(100_000) as usize);
    let mut names = HashSet::new();
    for _ in 0..tensor_count {
        let name = r.string(limits.max_string_bytes)?;
        if !names.insert(name.clone()) {
            return Err(Error::Invalid(format!("duplicate tensor name {name:?}")));
        }
        let ndim = r.u32()?;
        if ndim == 0 || ndim > limits.max_dimensions || ndim > 4 {
            return Err(Error::Invalid(format!(
                "tensor {name:?} has invalid dimension count {ndim} at byte {} (limit {})",
                r.pos - 4,
                limits.max_dimensions.min(4)
            )));
        }
        let mut dims = Vec::with_capacity(ndim as usize);
        let mut elements = 1u64;
        for _ in 0..ndim {
            let d = r.u64()?;
            if d == 0 {
                return Err(Error::Invalid(format!(
                    "tensor {name:?} has zero dimension at byte {}",
                    r.pos - 8
                )));
            }
            elements = elements.checked_mul(d).ok_or_else(|| {
                Error::Invalid(format!(
                    "tensor {name:?} element count overflow at byte {}",
                    r.pos - 8
                ))
            })?;
            dims.push(d);
        }
        let ty = r.u32()?;
        let offset = r.u64()?;
        let (block, bytes) = type_layout(ty).ok_or_else(|| {
            Error::Invalid(format!("tensor {name:?} uses unsupported GGML type {ty}"))
        })?;
        if !elements.is_multiple_of(block) {
            return Err(Error::Invalid(format!("tensor {name:?} element count {elements} is not divisible by type {ty} block size {block}")));
        }
        let storage = (elements / block)
            .checked_mul(bytes)
            .ok_or_else(|| Error::Invalid(format!("tensor {name:?} storage size overflow")))?;
        tensors.push(Tensor {
            name,
            dimensions: dims,
            ggml_type: ty,
            quantization: type_name(ty).to_owned(),
            offset,
            absolute_offset: 0,
            storage_bytes: storage,
        });
    }
    // GGUF tensor offsets are relative to the aligned data section. Check the
    // declared ranges as well as each range's alignment; payloads are never read.
    let data_start = r
        .pos
        .checked_add(alignment as u64 - 1)
        .ok_or_else(|| Error::Invalid("data offset overflow".into()))?
        & !(alignment as u64 - 1);
    let mut total = 0u64;
    let mut ranges = Vec::with_capacity(tensors.len());
    for (index, t) in tensors.iter_mut().enumerate() {
        if t.offset % (alignment as u64) != 0 {
            return Err(Error::Invalid(format!(
                "tensor {:?} offset {} is not aligned to {alignment}",
                t.name, t.offset
            )));
        }
        t.absolute_offset = data_start
            .checked_add(t.offset)
            .ok_or_else(|| Error::Invalid("tensor absolute offset overflow".into()))?;
        let end = t
            .absolute_offset
            .checked_add(t.storage_bytes)
            .ok_or_else(|| Error::Invalid("tensor end offset overflow".into()))?;
        if end > r.len {
            return Err(Error::Invalid(format!(
                "tensor {:?} range {}..{} exceeds file size {}",
                t.name, t.absolute_offset, end, r.len
            )));
        }
        if t.storage_bytes != 0 {
            ranges.push((t.absolute_offset, end, index));
        }
        total = total
            .checked_add(t.storage_bytes)
            .ok_or_else(|| Error::Invalid("aggregate storage size overflow".into()))?;
    }
    ranges.sort_unstable_by_key(|range| range.0);
    for pair in ranges.windows(2) {
        let (_, end, _) = pair[0];
        let (next_start, _, _) = pair[1];
        if next_start < end {
            return Err(Error::Invalid(format!(
                "tensor storage ranges overlap at byte {next_start} (previous range ends at {end})"
            )));
        }
    }
    Ok(Report {
        version,
        alignment,
        architecture,
        metadata,
        tensors,
        total_storage_bytes: total,
    })
}
