use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

const CONTAINER_BITS: u32 = 16;
const CONTAINER_SIZE: usize = 1 << CONTAINER_BITS;
const ARRAY_LIMIT: usize = 4096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BitmapError {
    InvalidEncoding(&'static str),
    LengthMismatch,
    UnknownColumn(String),
    UnknownValue(String),
}

impl fmt::Display for BitmapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEncoding(reason) => write!(f, "invalid bitmap encoding: {reason}"),
            Self::LengthMismatch => write!(f, "column lengths differ"),
            Self::UnknownColumn(name) => write!(f, "unknown column: {name}"),
            Self::UnknownValue(value) => write!(f, "unknown value: {value}"),
        }
    }
}
impl std::error::Error for BitmapError {}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Container {
    Array(Vec<u16>),
    Bitmap(Box<[u64; 1024]>),
    Run(Vec<(u16, u16)>),
}

impl Container {
    fn from_sorted(values: &[u16]) -> Self {
        let mut runs = Vec::new();
        for &value in values {
            match runs.last_mut() {
                Some((_, end)) if (*end as u32) + 1 == value as u32 => *end = value,
                _ => runs.push((value, value)),
            }
        }
        let run_bytes = 2 + runs.len() * 4;
        if run_bytes < values.len() * 2 && run_bytes < 8192 {
            return Self::Run(runs);
        }
        if values.len() <= ARRAY_LIMIT {
            return Self::Array(values.to_vec());
        }
        let mut words = Box::new([0u64; 1024]);
        for &value in values {
            words[value as usize / 64] |= 1u64 << (value % 64);
        }
        Self::Bitmap(words)
    }

    fn for_each(&self, mut f: impl FnMut(u16)) {
        match self {
            Self::Array(values) => values.iter().copied().for_each(f),
            Self::Run(runs) => {
                for &(start, end) in runs {
                    for value in start..=end {
                        f(value);
                    }
                }
            }
            Self::Bitmap(words) => {
                for (wi, &word) in words.iter().enumerate() {
                    let mut remaining = word;
                    while remaining != 0 {
                        let bit = remaining.trailing_zeros() as usize;
                        f((wi * 64 + bit) as u16);
                        remaining &= remaining - 1;
                    }
                }
            }
        }
    }

    fn encoded_len(&self) -> usize {
        match self {
            Self::Array(v) => 2 + v.len() * 2,
            Self::Bitmap(_) => 8192,
            Self::Run(v) => 2 + v.len() * 4,
        }
    }

    fn words(&self) -> [u64; 1024] {
        let mut result = [0u64; 1024];
        match self {
            Self::Bitmap(words) => result.copy_from_slice(words.as_ref()),
            _ => self.for_each(|v| result[v as usize / 64] |= 1u64 << (v % 64)),
        }
        result
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Bitmap {
    containers: BTreeMap<u16, Container>,
    cardinality: usize,
}

impl Bitmap {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn from_values(values: impl IntoIterator<Item = u32>) -> Self {
        let mut grouped: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
        for value in values {
            grouped
                .entry((value >> CONTAINER_BITS) as u16)
                .or_default()
                .push(value as u16);
        }
        let mut containers = BTreeMap::new();
        let mut cardinality = 0;
        for (key, mut lows) in grouped {
            lows.sort_unstable();
            lows.dedup();
            cardinality += lows.len();
            containers.insert(key, Container::from_sorted(&lows));
        }
        Self {
            containers,
            cardinality,
        }
    }
    pub fn len(&self) -> usize {
        self.cardinality
    }
    pub fn is_empty(&self) -> bool {
        self.cardinality == 0
    }
    pub fn encoded_bytes(&self) -> usize {
        8 + self
            .containers
            .values()
            .map(|c| 4 + c.encoded_len())
            .sum::<usize>()
    }
    pub fn contains(&self, value: u32) -> bool {
        self.containers
            .get(&((value >> 16) as u16))
            .is_some_and(|c| {
                let mut found = false;
                c.for_each(|v| found |= v == value as u16);
                found
            })
    }
    pub fn values(&self) -> Vec<u32> {
        let mut values = Vec::with_capacity(self.cardinality);
        for (&high, container) in &self.containers {
            container.for_each(|low| values.push(((high as u32) << 16) | low as u32));
        }
        values
    }
    fn combine(&self, other: &Self, op: fn(u64, u64) -> u64) -> Self {
        let mut keys = BTreeSet::new();
        keys.extend(self.containers.keys());
        keys.extend(other.containers.keys());
        let mut containers = BTreeMap::new();
        let mut cardinality = 0;
        for key in keys {
            let a = self
                .containers
                .get(key)
                .map(Container::words)
                .unwrap_or([0; 1024]);
            let b = other
                .containers
                .get(key)
                .map(Container::words)
                .unwrap_or([0; 1024]);
            let words: Vec<u64> = a.iter().zip(b.iter()).map(|(&x, &y)| op(x, y)).collect();
            let count: usize = words.iter().map(|w| w.count_ones() as usize).sum();
            if count > 0 {
                cardinality += count;
                let mut low_values = Vec::with_capacity(count);
                for (wi, &word) in words.iter().enumerate() {
                    let mut w = word;
                    while w != 0 {
                        let bit = w.trailing_zeros() as usize;
                        low_values.push((wi * 64 + bit) as u16);
                        w &= w - 1;
                    }
                }
                containers.insert(*key, Container::from_sorted(&low_values));
            }
        }
        Self {
            containers,
            cardinality,
        }
    }
    pub fn and(&self, other: &Self) -> Self {
        self.combine(other, |a, b| a & b)
    }
    pub fn or(&self, other: &Self) -> Self {
        self.combine(other, |a, b| a | b)
    }
    pub fn and_not(&self, other: &Self) -> Self {
        self.combine(other, |a, b| a & !b)
    }
    pub fn intersection_cardinality(&self, other: &Self) -> usize {
        self.containers
            .iter()
            .filter_map(|(key, a)| other.containers.get(key).map(|b| (a, b)))
            .map(|(a, b)| {
                let aw = a.words();
                let bw = b.words();
                aw.iter()
                    .zip(bw.iter())
                    .map(|(x, y)| (x & y).count_ones() as usize)
                    .sum::<usize>()
            })
            .sum()
    }
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.encoded_bytes());
        out.extend_from_slice(b"RBM1");
        out.extend_from_slice(&(self.containers.len() as u32).to_le_bytes());
        for (&key, container) in &self.containers {
            out.extend_from_slice(&key.to_le_bytes());
            match container {
                Container::Array(values) => {
                    out.push(0);
                    out.extend_from_slice(&(values.len() as u32).to_le_bytes());
                    for v in values {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
                Container::Bitmap(words) => {
                    out.push(1);
                    out.extend_from_slice(&(words.len() as u32).to_le_bytes());
                    for w in words.iter() {
                        out.extend_from_slice(&w.to_le_bytes());
                    }
                }
                Container::Run(runs) => {
                    out.push(2);
                    out.extend_from_slice(&(runs.len() as u32).to_le_bytes());
                    for (a, b) in runs {
                        out.extend_from_slice(&a.to_le_bytes());
                        out.extend_from_slice(&b.to_le_bytes());
                    }
                }
            }
        }
        out
    }
    pub fn deserialize(bytes: &[u8]) -> Result<Self, BitmapError> {
        let mut r = Reader { bytes, pos: 0 };
        if r.take(4)? != b"RBM1" {
            return Err(BitmapError::InvalidEncoding("bad magic"));
        }
        let count = r.u32()? as usize;
        let mut values = Vec::new();
        let mut previous = None;
        for _ in 0..count {
            let key = r.u16()?;
            if previous.is_some_and(|p| p >= key) {
                return Err(BitmapError::InvalidEncoding(
                    "container keys are not ordered",
                ));
            }
            previous = Some(key);
            let kind = r.u8()?;
            let n = r.u32()? as usize;
            let mut lows = Vec::new();
            match kind {
                0 => {
                    if n > CONTAINER_SIZE {
                        return Err(BitmapError::InvalidEncoding("oversized array"));
                    }
                    for _ in 0..n {
                        lows.push(r.u16()?);
                    }
                }
                1 => {
                    if n != 1024 {
                        return Err(BitmapError::InvalidEncoding("bitmap word count"));
                    }
                    for wi in 0..n {
                        let mut w = r.u64()?;
                        while w != 0 {
                            let bit = w.trailing_zeros() as usize;
                            lows.push((wi * 64 + bit) as u16);
                            w &= w - 1;
                        }
                    }
                }
                2 => {
                    if n > CONTAINER_SIZE {
                        return Err(BitmapError::InvalidEncoding("oversized runs"));
                    }
                    let mut end = None;
                    for _ in 0..n {
                        let a = r.u16()?;
                        let b = r.u16()?;
                        if a > b || end.is_some_and(|v| a <= v) {
                            return Err(BitmapError::InvalidEncoding("invalid runs"));
                        }
                        lows.extend(a..=b);
                        end = Some(b);
                    }
                }
                _ => return Err(BitmapError::InvalidEncoding("unknown container type")),
            }
            if lows.windows(2).any(|w| w[0] >= w[1]) {
                return Err(BitmapError::InvalidEncoding(
                    "values are not strictly ordered",
                ));
            }
            if lows.is_empty() {
                return Err(BitmapError::InvalidEncoding("empty container"));
            }
            let canonical = Container::from_sorted(&lows);
            let canonical_kind = match canonical {
                Container::Array(_) => 0,
                Container::Bitmap(_) => 1,
                Container::Run(_) => 2,
            };
            if canonical_kind != kind {
                return Err(BitmapError::InvalidEncoding("non-canonical container type"));
            }
            values.extend(
                lows.into_iter()
                    .map(|low| ((key as u32) << 16) | low as u32),
            );
        }
        if r.pos != bytes.len() {
            return Err(BitmapError::InvalidEncoding("trailing bytes"));
        }
        Ok(Self::from_values(values))
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], BitmapError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(BitmapError::InvalidEncoding("length overflow"))?;
        let s = self
            .bytes
            .get(self.pos..end)
            .ok_or(BitmapError::InvalidEncoding("truncated input"))?;
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, BitmapError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, BitmapError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, BitmapError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, BitmapError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ColumnData {
    Integers(Vec<Option<i64>>),
    Categories(Vec<Option<String>>),
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BitmapIndex {
    rows: usize,
    columns: BTreeMap<String, BTreeMap<String, Bitmap>>,
    dictionaries: BTreeMap<String, Vec<String>>,
}

impl BitmapIndex {
    pub fn build(
        columns: impl IntoIterator<Item = (String, ColumnData)>,
    ) -> Result<Self, BitmapError> {
        let mut indexed = BTreeMap::new();
        let mut dictionaries = BTreeMap::new();
        let mut rows = None;
        for (name, data) in columns {
            let mut values: Vec<Option<String>> = match data {
                ColumnData::Integers(v) => {
                    v.into_iter().map(|x| x.map(|n| n.to_string())).collect()
                }
                ColumnData::Categories(v) => v,
            };
            if let Some(expected) = rows {
                if expected != values.len() {
                    return Err(BitmapError::LengthMismatch);
                }
            } else {
                rows = Some(values.len());
            }
            let dict: Vec<String> = values
                .iter()
                .flatten()
                .cloned()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let ids: BTreeMap<String, u32> = dict
                .iter()
                .enumerate()
                .map(|(i, v)| (v.clone(), i as u32))
                .collect();
            let mut bitmaps = BTreeMap::new();
            for value in &dict {
                let _id = ids[value];
                bitmaps.insert(
                    value.clone(),
                    Bitmap::from_values(
                        values.iter().enumerate().filter_map(|(row, v)| {
                            (v.as_ref() == Some(value)).then_some(row as u32)
                        }),
                    ),
                );
            }
            // Null is indexed explicitly, with a stable dictionary entry after concrete values.
            let null_rows = values
                .iter()
                .enumerate()
                .filter_map(|(row, v)| v.is_none().then_some(row as u32));
            bitmaps.insert("\0NULL".to_owned(), Bitmap::from_values(null_rows));
            values.clear();
            dictionaries.insert(name.clone(), dict);
            indexed.insert(name, bitmaps);
        }
        Ok(Self {
            rows: rows.unwrap_or(0),
            columns: indexed,
            dictionaries,
        })
    }
    pub fn rows(&self) -> usize {
        self.rows
    }
    pub fn columns_encoded_bytes(&self) -> usize {
        self.columns
            .values()
            .flat_map(BTreeMap::values)
            .map(Bitmap::encoded_bytes)
            .sum()
    }
    pub fn dictionary(&self, column: &str) -> Option<&[String]> {
        self.dictionaries.get(column).map(Vec::as_slice)
    }
    pub fn lookup(&self, column: &str, value: &str) -> Result<&Bitmap, BitmapError> {
        self.columns
            .get(column)
            .ok_or_else(|| BitmapError::UnknownColumn(column.to_owned()))?
            .get(value)
            .ok_or_else(|| BitmapError::UnknownValue(value.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn algebra_matches_scalar_and_round_trips_all_adaptive_forms() {
        let a = Bitmap::from_values((0..10_000).filter(|x| x % 3 != 0).chain([65_536, 131_071]));
        let b = Bitmap::from_values((0..10_000).filter(|x| x % 5 == 0).chain([65_536]));
        let av: BTreeSet<_> = a.values().into_iter().collect();
        let bv: BTreeSet<_> = b.values().into_iter().collect();
        assert_eq!(
            a.and(&b).values(),
            av.intersection(&bv).copied().collect::<Vec<_>>()
        );
        assert_eq!(a.or(&b).len(), av.union(&bv).count());
        assert_eq!(
            a.and_not(&b).values(),
            av.difference(&bv).copied().collect::<Vec<_>>()
        );
        assert_eq!(a.intersection_cardinality(&b), av.intersection(&bv).count());
        assert_eq!(Bitmap::deserialize(&a.serialize()).unwrap(), a);
        let run = Bitmap::from_values(100..20_000);
        assert_eq!(Bitmap::deserialize(&run.serialize()).unwrap(), run);
        let dense = Bitmap::from_values(0..65_536);
        assert_eq!(Bitmap::deserialize(&dense.serialize()).unwrap(), dense);
    }
    #[test]
    fn index_encodes_sorted_dictionary_and_nulls() {
        let index = BitmapIndex::build([(
            "tier".into(),
            ColumnData::Categories(vec![
                Some("b".into()),
                None,
                Some("a".into()),
                Some("b".into()),
            ]),
        )])
        .unwrap();
        assert_eq!(index.dictionary("tier").unwrap(), &["a", "b"]);
        assert_eq!(index.lookup("tier", "b").unwrap().values(), vec![0, 3]);
        assert_eq!(index.lookup("tier", "\0NULL").unwrap().values(), vec![1]);
    }
}
