use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};

/// A value that can appear in a grouping key or an aggregate result.
///
/// Floating-point equality follows grouping semantics: signed zeroes compare
/// equal, and all NaN payloads compare equal.
#[derive(Clone, Debug)]
pub enum ScalarValue {
    Int64(i64),
    Float64(f64),
    Utf8(String),
}

impl ScalarValue {
    fn canonical_float_bits(value: f64) -> u64 {
        if value == 0.0 {
            0
        } else if value.is_nan() {
            f64::NAN.to_bits()
        } else {
            value.to_bits()
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int64(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float64(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Utf8(value) => Some(value),
            _ => None,
        }
    }
}

impl PartialEq for ScalarValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int64(a), Self::Int64(b)) => a == b,
            (Self::Float64(a), Self::Float64(b)) => {
                Self::canonical_float_bits(*a) == Self::canonical_float_bits(*b)
            }
            (Self::Utf8(a), Self::Utf8(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for ScalarValue {}

impl Hash for ScalarValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Int64(value) => {
                0_u8.hash(state);
                value.hash(state);
            }
            Self::Float64(value) => {
                1_u8.hash(state);
                Self::canonical_float_bits(*value).hash(state);
            }
            Self::Utf8(value) => {
                2_u8.hash(state);
                value.hash(state);
            }
        }
    }
}

impl PartialOrd for ScalarValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ScalarValue {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Int64(a), Self::Int64(b)) => a.cmp(b),
            (Self::Float64(a), Self::Float64(b)) => {
                let left = f64::from_bits(Self::canonical_float_bits(*a));
                let right = f64::from_bits(Self::canonical_float_bits(*b));
                left.total_cmp(&right)
            }
            (Self::Utf8(a), Self::Utf8(b)) => a.cmp(b),
            (Self::Int64(_), _) => Ordering::Less,
            (Self::Float64(_), Self::Int64(_)) => Ordering::Greater,
            (Self::Float64(_), Self::Utf8(_)) => Ordering::Less,
            (Self::Utf8(_), _) => Ordering::Greater,
        }
    }
}

/// A compact row-validity bitmap. A set bit means that the value is present.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Validity {
    bits: Vec<u64>,
    len: usize,
}

impl Validity {
    pub fn all_valid(len: usize) -> Self {
        let mut bits = vec![u64::MAX; word_count(len)];
        if let Some(last) = bits.last_mut() {
            let remainder = len % 64;
            if remainder != 0 {
                *last = (1_u64 << remainder) - 1;
            }
        }
        Self { bits, len }
    }

    pub fn all_null(len: usize) -> Self {
        Self {
            bits: vec![0; word_count(len)],
            len,
        }
    }

    pub fn from_bools(validity: impl IntoIterator<Item = bool>) -> Self {
        let values: Vec<bool> = validity.into_iter().collect();
        let mut result = Self::all_null(values.len());
        for (index, valid) in values.into_iter().enumerate() {
            if valid {
                result.set_valid(index);
            }
        }
        result
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns false for an index outside the bitmap.
    pub fn is_valid(&self, index: usize) -> bool {
        index < self.len && self.bits[index / 64] & (1_u64 << (index % 64)) != 0
    }

    pub fn count_valid(&self) -> usize {
        self.bits
            .iter()
            .enumerate()
            .map(|(word_index, word)| {
                let remaining = self.len.saturating_sub(word_index * 64).min(64);
                if remaining == 64 {
                    word.count_ones() as usize
                } else if remaining == 0 {
                    0
                } else {
                    (word & ((1_u64 << remaining) - 1)).count_ones() as usize
                }
            })
            .sum()
    }

    pub fn slice(&self, offset: usize, len: usize) -> Result<Self, DataError> {
        validate_slice(offset, len, self.len)?;
        let mut sliced = Self::all_null(len);
        for row in 0..len {
            if self.is_valid(offset + row) {
                sliced.set_valid(row);
            }
        }
        Ok(sliced)
    }

    fn set_valid(&mut self, index: usize) {
        self.bits[index / 64] |= 1_u64 << (index % 64);
    }
}

/// An integer vector with a validity bitmap.
#[derive(Clone, Debug, PartialEq)]
pub struct Int64Column {
    values: Vec<i64>,
    validity: Validity,
}

impl Int64Column {
    pub fn new(values: Vec<i64>, validity: Validity) -> Result<Self, DataError> {
        validate_column_len(values.len(), validity.len())?;
        Ok(Self { values, validity })
    }

    pub fn from_values(values: Vec<i64>) -> Self {
        let validity = Validity::all_valid(values.len());
        Self { values, validity }
    }

    pub fn from_optional(values: impl IntoIterator<Item = Option<i64>>) -> Self {
        let (values, validity) = collect_optional(values);
        Self { values, validity }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn values(&self) -> &[i64] {
        &self.values
    }

    pub fn validity(&self) -> &Validity {
        &self.validity
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get(&self, row: usize) -> Option<i64> {
        self.validity
            .is_valid(row)
            .then(|| self.values.get(row).copied())
            .flatten()
    }

    pub fn slice(&self, offset: usize, len: usize) -> Result<Self, DataError> {
        validate_slice(offset, len, self.len())?;
        Self::new(
            self.values[offset..offset + len].to_vec(),
            self.validity.slice(offset, len)?,
        )
    }
}

/// A floating-point vector with a validity bitmap.
#[derive(Clone, Debug, PartialEq)]
pub struct Float64Column {
    values: Vec<f64>,
    validity: Validity,
}

impl Float64Column {
    pub fn new(values: Vec<f64>, validity: Validity) -> Result<Self, DataError> {
        validate_column_len(values.len(), validity.len())?;
        Ok(Self { values, validity })
    }

    pub fn from_values(values: Vec<f64>) -> Self {
        let validity = Validity::all_valid(values.len());
        Self { values, validity }
    }

    pub fn from_optional(values: impl IntoIterator<Item = Option<f64>>) -> Self {
        let (values, validity) = collect_optional(values);
        Self { values, validity }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn values(&self) -> &[f64] {
        &self.values
    }

    pub fn validity(&self) -> &Validity {
        &self.validity
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn get(&self, row: usize) -> Option<f64> {
        self.validity
            .is_valid(row)
            .then(|| self.values.get(row).copied())
            .flatten()
    }

    pub fn slice(&self, offset: usize, len: usize) -> Result<Self, DataError> {
        validate_slice(offset, len, self.len())?;
        Self::new(
            self.values[offset..offset + len].to_vec(),
            self.validity.slice(offset, len)?,
        )
    }
}

/// A dictionary-encoded UTF-8 vector. Null rows may contain any in-range or
/// out-of-range index because their index is never observed.
#[derive(Clone, Debug, PartialEq)]
pub struct DictionaryColumn {
    dictionary: Vec<String>,
    indices: Vec<u32>,
    canonical_indices: Vec<u32>,
    validity: Validity,
}

impl DictionaryColumn {
    pub fn new(
        dictionary: Vec<String>,
        indices: Vec<u32>,
        validity: Validity,
    ) -> Result<Self, DataError> {
        validate_column_len(indices.len(), validity.len())?;
        let mut canonical_lookup = HashMap::<&str, u32>::with_capacity(dictionary.len());
        let mut canonical_indices = Vec::with_capacity(dictionary.len());
        for value in &dictionary {
            let canonical = if let Some(index) = canonical_lookup.get(value.as_str()) {
                *index
            } else {
                let index = u32::try_from(canonical_lookup.len()).map_err(|_| {
                    DataError::DictionaryTooLarge {
                        entries: canonical_lookup.len() + 1,
                    }
                })?;
                canonical_lookup.insert(value.as_str(), index);
                index
            };
            canonical_indices.push(canonical);
        }
        for (row, index) in indices.iter().copied().enumerate() {
            if validity.is_valid(row) && index as usize >= dictionary.len() {
                return Err(DataError::InvalidDictionaryIndex {
                    row,
                    index,
                    dictionary_len: dictionary.len(),
                });
            }
        }
        Ok(Self {
            dictionary,
            indices,
            canonical_indices,
            validity,
        })
    }

    pub fn from_strings<I, S>(values: I) -> Result<Self, DataError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::from_optional_strings(values.into_iter().map(|value| Some(value.into())))
    }

    pub fn from_optional_strings<I, S>(values: I) -> Result<Self, DataError>
    where
        I: IntoIterator<Item = Option<S>>,
        S: Into<String>,
    {
        let mut dictionary = Vec::new();
        let mut lookup = HashMap::<String, u32>::new();
        let mut indices = Vec::new();
        let mut validity = Vec::new();
        for value in values {
            match value {
                Some(value) => {
                    let value = value.into();
                    let index = if let Some(index) = lookup.get(&value) {
                        *index
                    } else {
                        let index = u32::try_from(dictionary.len()).map_err(|_| {
                            DataError::DictionaryTooLarge {
                                entries: dictionary.len() + 1,
                            }
                        })?;
                        lookup.insert(value.clone(), index);
                        dictionary.push(value);
                        index
                    };
                    indices.push(index);
                    validity.push(true);
                }
                None => {
                    indices.push(0);
                    validity.push(false);
                }
            }
        }
        Self::new(dictionary, indices, Validity::from_bools(validity))
    }

    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn dictionary(&self) -> &[String] {
        &self.dictionary
    }

    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    pub fn validity(&self) -> &Validity {
        &self.validity
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn get(&self, row: usize) -> Option<&str> {
        if !self.validity.is_valid(row) {
            return None;
        }
        self.dictionary
            .get(*self.indices.get(row)? as usize)
            .map(String::as_str)
    }

    pub fn index(&self, row: usize) -> Option<u32> {
        self.validity
            .is_valid(row)
            .then(|| self.indices.get(row).copied())
            .flatten()
    }

    /// Returns the stable index shared by duplicate dictionary entries.
    pub fn distinct_index(&self, row: usize) -> Option<u32> {
        let index = self.index(row)? as usize;
        self.canonical_indices.get(index).copied()
    }

    pub fn slice(&self, offset: usize, len: usize) -> Result<Self, DataError> {
        validate_slice(offset, len, self.len())?;
        Self::new(
            self.dictionary.clone(),
            self.indices[offset..offset + len].to_vec(),
            self.validity.slice(offset, len)?,
        )
    }
}

/// A typed column in a record batch.
#[derive(Clone, Debug, PartialEq)]
pub enum Column {
    Int64(Int64Column),
    Float64(Float64Column),
    Utf8(DictionaryColumn),
}

impl Column {
    pub fn len(&self) -> usize {
        match self {
            Self::Int64(column) => column.len(),
            Self::Float64(column) => column.len(),
            Self::Utf8(column) => column.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_valid(&self, row: usize) -> bool {
        match self {
            Self::Int64(column) => column.validity.is_valid(row),
            Self::Float64(column) => column.validity.is_valid(row),
            Self::Utf8(column) => column.validity.is_valid(row),
        }
    }

    pub fn value(&self, row: usize) -> Option<ScalarValue> {
        match self {
            Self::Int64(column) => column.get(row).map(ScalarValue::Int64),
            Self::Float64(column) => column.get(row).map(ScalarValue::Float64),
            Self::Utf8(column) => column
                .get(row)
                .map(|value| ScalarValue::Utf8(value.to_owned())),
        }
    }

    pub fn slice(&self, offset: usize, len: usize) -> Result<Self, DataError> {
        match self {
            Self::Int64(column) => column.slice(offset, len).map(Self::Int64),
            Self::Float64(column) => column.slice(offset, len).map(Self::Float64),
            Self::Utf8(column) => column.slice(offset, len).map(Self::Utf8),
        }
    }
}

/// A set of equal-length columns representing a typed batch of rows.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    columns: Vec<Column>,
    row_count: usize,
}

impl Batch {
    /// Constructs a batch, inferring its row count from its first column.
    /// An empty column list represents an empty batch.
    pub fn new(columns: Vec<Column>) -> Result<Self, DataError> {
        let row_count = columns.first().map_or(0, Column::len);
        Self::with_row_count(columns, row_count)
    }

    /// Constructs a batch with an explicit row count, including a batch with
    /// no materialized columns.
    pub fn with_row_count(columns: Vec<Column>, row_count: usize) -> Result<Self, DataError> {
        for (column, values) in columns.iter().enumerate() {
            if values.len() != row_count {
                return Err(DataError::BatchColumnLength {
                    column,
                    expected: row_count,
                    actual: values.len(),
                });
            }
        }
        Ok(Self { columns, row_count })
    }

    pub fn row_count(&self) -> usize {
        self.row_count
    }

    pub fn column(&self, index: usize) -> Option<&Column> {
        self.columns.get(index)
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub fn slice(&self, offset: usize, len: usize) -> Result<Self, DataError> {
        validate_slice(offset, len, self.row_count)?;
        let columns = self
            .columns
            .iter()
            .map(|column| column.slice(offset, len))
            .collect::<Result<Vec<_>, _>>()?;
        Self::with_row_count(columns, len)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DataError {
    ColumnLengthMismatch {
        values: usize,
        validity: usize,
    },
    BatchColumnLength {
        column: usize,
        expected: usize,
        actual: usize,
    },
    InvalidDictionaryIndex {
        row: usize,
        index: u32,
        dictionary_len: usize,
    },
    DictionaryTooLarge {
        entries: usize,
    },
    SliceOutOfBounds {
        offset: usize,
        len: usize,
        total: usize,
    },
}

impl fmt::Display for DataError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ColumnLengthMismatch { values, validity } => write!(
                formatter,
                "column has {values} values but validity bitmap has {validity} rows"
            ),
            Self::BatchColumnLength {
                column,
                expected,
                actual,
            } => write!(
                formatter,
                "batch column {column} has {actual} rows; expected {expected}"
            ),
            Self::InvalidDictionaryIndex {
                row,
                index,
                dictionary_len,
            } => write!(
                formatter,
                "dictionary index {index} at row {row} is outside dictionary of length {dictionary_len}"
            ),
            Self::DictionaryTooLarge { entries } => {
                write!(formatter, "dictionary has too many entries for u32 indices: {entries}")
            }
            Self::SliceOutOfBounds { offset, len, total } => write!(
                formatter,
                "slice [{offset}, {}) is outside a vector of length {total}",
                offset.saturating_add(*len)
            ),
        }
    }
}

impl std::error::Error for DataError {}

fn collect_optional<T: Copy + Default>(
    values: impl IntoIterator<Item = Option<T>>,
) -> (Vec<T>, Validity) {
    let mut raw = Vec::new();
    let mut validity = Vec::new();
    for value in values {
        match value {
            Some(value) => {
                raw.push(value);
                validity.push(true);
            }
            None => {
                raw.push(T::default());
                validity.push(false);
            }
        }
    }
    (raw, Validity::from_bools(validity))
}

fn validate_column_len(values: usize, validity: usize) -> Result<(), DataError> {
    if values != validity {
        return Err(DataError::ColumnLengthMismatch { values, validity });
    }
    Ok(())
}

fn validate_slice(offset: usize, len: usize, total: usize) -> Result<(), DataError> {
    if offset > total || len > total.saturating_sub(offset) {
        return Err(DataError::SliceOutOfBounds { offset, len, total });
    }
    Ok(())
}

fn word_count(len: usize) -> usize {
    len.div_ceil(64)
}
