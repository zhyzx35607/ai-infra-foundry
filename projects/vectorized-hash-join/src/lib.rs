use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};

/// A bit-packed validity bitmap. A set bit denotes a non-null value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidityMask {
    len: usize,
    bits: Vec<u64>,
}

impl ValidityMask {
    pub fn all_valid(len: usize) -> Self {
        let mut mask = Self {
            len,
            bits: vec![u64::MAX; word_count(len)],
        };
        mask.clear_unused_bits();
        mask
    }

    pub fn all_null(len: usize) -> Self {
        Self {
            len,
            bits: vec![0; word_count(len)],
        }
    }

    pub fn from_bools(validity: &[bool]) -> Self {
        let mut mask = Self::all_null(validity.len());
        for (row, is_valid) in validity.iter().copied().enumerate() {
            if is_valid {
                mask.set_valid_unchecked(row, true);
            }
        }
        mask
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn is_valid(&self, row: usize) -> bool {
        row < self.len && (self.bits[row / 64] & (1u64 << (row % 64))) != 0
    }

    pub fn set_valid(&mut self, row: usize, is_valid: bool) -> Result<(), JoinError> {
        if row >= self.len {
            return Err(JoinError::RowOutOfBounds { row, len: self.len });
        }
        self.set_valid_unchecked(row, is_valid);
        Ok(())
    }

    fn set_valid_unchecked(&mut self, row: usize, is_valid: bool) {
        let bit = 1u64 << (row % 64);
        if is_valid {
            self.bits[row / 64] |= bit;
        } else {
            self.bits[row / 64] &= !bit;
        }
    }

    fn clear_unused_bits(&mut self) {
        let used = self.len % 64;
        if used != 0 {
            if let Some(last) = self.bits.last_mut() {
                *last &= (1u64 << used) - 1;
            }
        }
    }
}

fn word_count(len: usize) -> usize {
    len / 64 + usize::from(len % 64 != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColumnType {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Bool,
    Bytes,
}

impl fmt::Display for ColumnType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Bool => "bool",
            Self::Bytes => "bytes",
        };
        f.write_str(name)
    }
}

/// Primitive column buffers and variable-width byte-slice values.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnData {
    I8(Vec<i8>),
    I16(Vec<i16>),
    I32(Vec<i32>),
    I64(Vec<i64>),
    U8(Vec<u8>),
    U16(Vec<u16>),
    U32(Vec<u32>),
    U64(Vec<u64>),
    F32(Vec<f32>),
    F64(Vec<f64>),
    Bool(Vec<bool>),
    Bytes(Vec<Vec<u8>>),
}

impl ColumnData {
    pub fn len(&self) -> usize {
        match self {
            Self::I8(values) => values.len(),
            Self::I16(values) => values.len(),
            Self::I32(values) => values.len(),
            Self::I64(values) => values.len(),
            Self::U8(values) => values.len(),
            Self::U16(values) => values.len(),
            Self::U32(values) => values.len(),
            Self::U64(values) => values.len(),
            Self::F32(values) => values.len(),
            Self::F64(values) => values.len(),
            Self::Bool(values) => values.len(),
            Self::Bytes(values) => values.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn column_type(&self) -> ColumnType {
        match self {
            Self::I8(_) => ColumnType::I8,
            Self::I16(_) => ColumnType::I16,
            Self::I32(_) => ColumnType::I32,
            Self::I64(_) => ColumnType::I64,
            Self::U8(_) => ColumnType::U8,
            Self::U16(_) => ColumnType::U16,
            Self::U32(_) => ColumnType::U32,
            Self::U64(_) => ColumnType::U64,
            Self::F32(_) => ColumnType::F32,
            Self::F64(_) => ColumnType::F64,
            Self::Bool(_) => ColumnType::Bool,
            Self::Bytes(_) => ColumnType::Bytes,
        }
    }

    fn empty_like(&self, capacity: usize) -> Result<Self, JoinError> {
        macro_rules! reserve_empty {
            ($variant:ident, $ty:ty) => {{
                let mut values: Vec<$ty> = Vec::new();
                values
                    .try_reserve_exact(capacity)
                    .map_err(|_| JoinError::AllocationFailed)?;
                Self::$variant(values)
            }};
        }
        Ok(match self {
            Self::I8(_) => reserve_empty!(I8, i8),
            Self::I16(_) => reserve_empty!(I16, i16),
            Self::I32(_) => reserve_empty!(I32, i32),
            Self::I64(_) => reserve_empty!(I64, i64),
            Self::U8(_) => reserve_empty!(U8, u8),
            Self::U16(_) => reserve_empty!(U16, u16),
            Self::U32(_) => reserve_empty!(U32, u32),
            Self::U64(_) => reserve_empty!(U64, u64),
            Self::F32(_) => reserve_empty!(F32, f32),
            Self::F64(_) => reserve_empty!(F64, f64),
            Self::Bool(_) => reserve_empty!(Bool, bool),
            Self::Bytes(_) => reserve_empty!(Bytes, Vec<u8>),
        })
    }

    fn append_default(&mut self) {
        match self {
            Self::I8(values) => values.push(0),
            Self::I16(values) => values.push(0),
            Self::I32(values) => values.push(0),
            Self::I64(values) => values.push(0),
            Self::U8(values) => values.push(0),
            Self::U16(values) => values.push(0),
            Self::U32(values) => values.push(0),
            Self::U64(values) => values.push(0),
            Self::F32(values) => values.push(0.0),
            Self::F64(values) => values.push(0.0),
            Self::Bool(values) => values.push(false),
            Self::Bytes(values) => values.push(Vec::new()),
        }
    }

    fn append_from(&mut self, source: &Self, row: usize) -> Result<(), JoinError> {
        match (self, source) {
            (Self::I8(target), Self::I8(values)) => target.push(values[row]),
            (Self::I16(target), Self::I16(values)) => target.push(values[row]),
            (Self::I32(target), Self::I32(values)) => target.push(values[row]),
            (Self::I64(target), Self::I64(values)) => target.push(values[row]),
            (Self::U8(target), Self::U8(values)) => target.push(values[row]),
            (Self::U16(target), Self::U16(values)) => target.push(values[row]),
            (Self::U32(target), Self::U32(values)) => target.push(values[row]),
            (Self::U64(target), Self::U64(values)) => target.push(values[row]),
            (Self::F32(target), Self::F32(values)) => target.push(values[row]),
            (Self::F64(target), Self::F64(values)) => target.push(values[row]),
            (Self::Bool(target), Self::Bool(values)) => target.push(values[row]),
            (Self::Bytes(target), Self::Bytes(values)) => target.push(values[row].clone()),
            (target, source) => {
                return Err(JoinError::ProjectionTypeMismatch {
                    target: target.column_type(),
                    source: source.column_type(),
                });
            }
        }
        Ok(())
    }

    fn key_at<'a>(
        &'a self,
        validity: &ValidityMask,
        row: usize,
        null_policy: NullKeyPolicy,
    ) -> Option<KeyRef<'a>> {
        if !validity.is_valid(row) {
            return match null_policy {
                NullKeyPolicy::NeverMatch => None,
                NullKeyPolicy::MatchNulls => Some(KeyRef::Null),
            };
        }

        match self {
            Self::I8(values) => Some(KeyRef::I8(values[row])),
            Self::I16(values) => Some(KeyRef::I16(values[row])),
            Self::I32(values) => Some(KeyRef::I32(values[row])),
            Self::I64(values) => Some(KeyRef::I64(values[row])),
            Self::U8(values) => Some(KeyRef::U8(values[row])),
            Self::U16(values) => Some(KeyRef::U16(values[row])),
            Self::U32(values) => Some(KeyRef::U32(values[row])),
            Self::U64(values) => Some(KeyRef::U64(values[row])),
            Self::F32(values) => {
                let value = values[row];
                if value.is_nan() {
                    None
                } else {
                    Some(KeyRef::F32(if value == 0.0 { 0 } else { value.to_bits() }))
                }
            }
            Self::F64(values) => {
                let value = values[row];
                if value.is_nan() {
                    None
                } else {
                    Some(KeyRef::F64(if value == 0.0 { 0 } else { value.to_bits() }))
                }
            }
            Self::Bool(values) => Some(KeyRef::Bool(values[row])),
            Self::Bytes(values) => Some(KeyRef::Bytes(values[row].as_slice())),
        }
    }
}

/// A column with its name, typed values, and an explicit validity bitmap.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub data: ColumnData,
    pub validity: ValidityMask,
}

impl Column {
    pub fn new(
        name: impl Into<String>,
        data: ColumnData,
        validity: ValidityMask,
    ) -> Result<Self, JoinError> {
        if data.len() != validity.len() {
            return Err(JoinError::ColumnLengthMismatch {
                values: data.len(),
                validity: validity.len(),
            });
        }
        Ok(Self {
            name: name.into(),
            data,
            validity,
        })
    }

    pub fn all_valid(name: impl Into<String>, data: ColumnData) -> Self {
        let validity = ValidityMask::all_valid(data.len());
        Self {
            name: name.into(),
            data,
            validity,
        }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn column_type(&self) -> ColumnType {
        self.data.column_type()
    }

    fn validate(&self) -> Result<(), JoinError> {
        if self.data.len() != self.validity.len() {
            return Err(JoinError::ColumnLengthMismatch {
                values: self.data.len(),
                validity: self.validity.len(),
            });
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinKind {
    Inner,
    Left,
    Full,
}

/// `NeverMatch` follows SQL null-key equality. `MatchNulls` treats null as a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NullKeyPolicy {
    NeverMatch,
    MatchNulls,
}

/// Controls which side is the primary ordering key in deterministic output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowOrder {
    ProbeThenBuild,
    BuildThenProbe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildStrategy {
    Linear,
    Hash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoinOptions {
    pub kind: JoinKind,
    pub null_key_policy: NullKeyPolicy,
    pub probe_batch_width: usize,
    pub row_order: RowOrder,
}

impl Default for JoinOptions {
    fn default() -> Self {
        Self {
            kind: JoinKind::Inner,
            null_key_policy: NullKeyPolicy::NeverMatch,
            probe_batch_width: 1024,
            row_order: RowOrder::ProbeThenBuild,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinError {
    ColumnLengthMismatch {
        values: usize,
        validity: usize,
    },
    KeyTypeMismatch {
        left: ColumnType,
        right: ColumnType,
    },
    InvalidProbeBatchWidth,
    RowOutOfBounds {
        row: usize,
        len: usize,
    },
    SelectionLengthMismatch {
        left: usize,
        right: usize,
    },
    ProjectionTypeMismatch {
        target: ColumnType,
        source: ColumnType,
    },
    CardinalityOverflow,
    AllocationFailed,
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ColumnLengthMismatch { values, validity } => write!(
                f,
                "column has {values} values but validity mask has {validity} rows"
            ),
            Self::KeyTypeMismatch { left, right } => {
                write!(
                    f,
                    "join key type mismatch: left is {left}, right is {right}"
                )
            }
            Self::InvalidProbeBatchWidth => f.write_str("probe batch width must be non-zero"),
            Self::RowOutOfBounds { row, len } => {
                write!(f, "row {row} is outside a column of length {len}")
            }
            Self::SelectionLengthMismatch { left, right } => write!(
                f,
                "selection vectors differ in length: left has {left}, right has {right}"
            ),
            Self::ProjectionTypeMismatch { target, source } => {
                write!(f, "cannot project {source} values into a {target} column")
            }
            Self::CardinalityOverflow => f.write_str("join cardinality exceeds usize capacity"),
            Self::AllocationFailed => f.write_str("unable to reserve memory for join output"),
        }
    }
}

impl Error for JoinError {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectionVector {
    pub left: Vec<Option<usize>>,
    pub right: Vec<Option<usize>>,
}

impl SelectionVector {
    pub fn len(&self) -> usize {
        self.left.len()
    }

    pub fn is_empty(&self) -> bool {
        self.left.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinDiagnostics {
    pub left_rows: usize,
    pub right_rows: usize,
    pub build_rows: usize,
    pub distinct_build_keys: usize,
    pub duplicate_build_rows: usize,
    pub matched_pairs: usize,
    pub unmatched_left_rows: usize,
    pub unmatched_right_rows: usize,
    pub output_rows: usize,
    pub null_left_rows: usize,
    pub null_right_rows: usize,
    pub probe_batches: usize,
    pub probe_batch_width: usize,
    pub build_strategy: BuildStrategy,
    pub key_type: ColumnType,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinResult {
    pub selection: SelectionVector,
    pub diagnostics: JoinDiagnostics,
}

#[derive(Debug)]
struct BuildEntry {
    key: OwnedKey,
    rows: Vec<usize>,
}

enum BuildTable {
    Linear(Vec<BuildEntry>),
    Hash(HashMap<u64, Vec<BuildEntry>>),
}

impl BuildTable {
    fn new() -> Self {
        Self::Linear(Vec::new())
    }

    fn insert(&mut self, key: KeyRef<'_>, row: usize) -> Result<bool, JoinError> {
        let hash = hash_key(key);
        let (is_duplicate, should_promote) = match self {
            Self::Linear(entries) => {
                let is_duplicate = insert_entry(entries, key, row)?;
                (
                    is_duplicate,
                    !is_duplicate && entries.len() > LINEAR_DISTINCT_KEY_LIMIT,
                )
            }
            Self::Hash(buckets) => {
                if let Some(entries) = buckets.get_mut(&hash) {
                    (insert_entry(entries, key, row)?, false)
                } else {
                    buckets
                        .try_reserve(1)
                        .map_err(|_| JoinError::AllocationFailed)?;
                    let mut entries = Vec::new();
                    insert_entry(&mut entries, key, row)?;
                    buckets.insert(hash, entries);
                    (false, false)
                }
            }
        };
        if should_promote {
            self.promote_to_hash()?;
        }
        Ok(is_duplicate)
    }

    fn strategy(&self) -> BuildStrategy {
        match self {
            Self::Linear(_) => BuildStrategy::Linear,
            Self::Hash(_) => BuildStrategy::Hash,
        }
    }

    fn promote_to_hash(&mut self) -> Result<(), JoinError> {
        let old_entries = match std::mem::replace(self, Self::Linear(Vec::new())) {
            Self::Linear(entries) => entries,
            hash_table @ Self::Hash(_) => {
                *self = hash_table;
                return Ok(());
            }
        };
        let mut buckets: HashMap<u64, Vec<BuildEntry>> = HashMap::new();
        buckets
            .try_reserve(old_entries.len())
            .map_err(|_| JoinError::AllocationFailed)?;
        for entry in old_entries {
            let hash = hash_key(entry.key.as_ref());
            if let Some(entries) = buckets.get_mut(&hash) {
                entries
                    .try_reserve(1)
                    .map_err(|_| JoinError::AllocationFailed)?;
                entries.push(entry);
            } else {
                let mut entries = Vec::new();
                entries
                    .try_reserve_exact(1)
                    .map_err(|_| JoinError::AllocationFailed)?;
                entries.push(entry);
                buckets.insert(hash, entries);
            }
        }
        *self = Self::Hash(buckets);
        Ok(())
    }

    fn lookup(&self, key: KeyRef<'_>) -> Option<&[usize]> {
        match self {
            Self::Linear(entries) => entries
                .iter()
                .find(|entry| key.matches(&entry.key))
                .map(|entry| entry.rows.as_slice()),
            Self::Hash(buckets) => buckets
                .get(&hash_key(key))?
                .iter()
                .find(|entry| key.matches(&entry.key))
                .map(|entry| entry.rows.as_slice()),
        }
    }
}

const LINEAR_DISTINCT_KEY_LIMIT: usize = 1;

fn insert_entry(
    entries: &mut Vec<BuildEntry>,
    key: KeyRef<'_>,
    row: usize,
) -> Result<bool, JoinError> {
    if let Some(entry) = entries.iter_mut().find(|entry| key.matches(&entry.key)) {
        entry
            .rows
            .try_reserve(1)
            .map_err(|_| JoinError::AllocationFailed)?;
        entry.rows.push(row);
        return Ok(true);
    }

    entries
        .try_reserve(1)
        .map_err(|_| JoinError::AllocationFailed)?;
    let mut rows = Vec::new();
    rows.try_reserve_exact(1)
        .map_err(|_| JoinError::AllocationFailed)?;
    rows.push(row);
    entries.push(BuildEntry {
        key: key.to_owned(),
        rows,
    });
    Ok(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum KeyRef<'a> {
    Null,
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    F32(u32),
    F64(u64),
    Bool(bool),
    Bytes(&'a [u8]),
}

#[derive(Debug)]
enum OwnedKey {
    Null,
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    F32(u32),
    F64(u64),
    Bool(bool),
    Bytes(Box<[u8]>),
}

impl KeyRef<'_> {
    fn to_owned(self) -> OwnedKey {
        match self {
            Self::Null => OwnedKey::Null,
            Self::I8(value) => OwnedKey::I8(value),
            Self::I16(value) => OwnedKey::I16(value),
            Self::I32(value) => OwnedKey::I32(value),
            Self::I64(value) => OwnedKey::I64(value),
            Self::U8(value) => OwnedKey::U8(value),
            Self::U16(value) => OwnedKey::U16(value),
            Self::U32(value) => OwnedKey::U32(value),
            Self::U64(value) => OwnedKey::U64(value),
            Self::F32(value) => OwnedKey::F32(value),
            Self::F64(value) => OwnedKey::F64(value),
            Self::Bool(value) => OwnedKey::Bool(value),
            Self::Bytes(value) => OwnedKey::Bytes(value.into()),
        }
    }

    fn matches(self, key: &OwnedKey) -> bool {
        match (self, key) {
            (Self::Null, OwnedKey::Null) => true,
            (Self::I8(left), OwnedKey::I8(right)) => left == *right,
            (Self::I16(left), OwnedKey::I16(right)) => left == *right,
            (Self::I32(left), OwnedKey::I32(right)) => left == *right,
            (Self::I64(left), OwnedKey::I64(right)) => left == *right,
            (Self::U8(left), OwnedKey::U8(right)) => left == *right,
            (Self::U16(left), OwnedKey::U16(right)) => left == *right,
            (Self::U32(left), OwnedKey::U32(right)) => left == *right,
            (Self::U64(left), OwnedKey::U64(right)) => left == *right,
            (Self::F32(left), OwnedKey::F32(right)) => left == *right,
            (Self::F64(left), OwnedKey::F64(right)) => left == *right,
            (Self::Bool(left), OwnedKey::Bool(right)) => left == *right,
            (Self::Bytes(left), OwnedKey::Bytes(right)) => left == right.as_ref(),
            _ => false,
        }
    }
}

impl OwnedKey {
    fn as_ref(&self) -> KeyRef<'_> {
        match self {
            Self::Null => KeyRef::Null,
            Self::I8(value) => KeyRef::I8(*value),
            Self::I16(value) => KeyRef::I16(*value),
            Self::I32(value) => KeyRef::I32(*value),
            Self::I64(value) => KeyRef::I64(*value),
            Self::U8(value) => KeyRef::U8(*value),
            Self::U16(value) => KeyRef::U16(*value),
            Self::U32(value) => KeyRef::U32(*value),
            Self::U64(value) => KeyRef::U64(*value),
            Self::F32(value) => KeyRef::F32(*value),
            Self::F64(value) => KeyRef::F64(*value),
            Self::Bool(value) => KeyRef::Bool(*value),
            Self::Bytes(value) => KeyRef::Bytes(value.as_ref()),
        }
    }
}

fn hash_key(key: KeyRef<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

fn checked_increment(value: &mut usize) -> Result<(), JoinError> {
    *value = value.checked_add(1).ok_or(JoinError::CardinalityOverflow)?;
    Ok(())
}

fn append_selection(
    selection: &mut SelectionVector,
    left: Option<usize>,
    right: Option<usize>,
) -> Result<(), JoinError> {
    if selection.left.len() != selection.right.len() {
        return Err(JoinError::SelectionLengthMismatch {
            left: selection.left.len(),
            right: selection.right.len(),
        });
    }
    selection
        .left
        .len()
        .checked_add(1)
        .ok_or(JoinError::CardinalityOverflow)?;
    selection
        .left
        .try_reserve(1)
        .map_err(|_| JoinError::AllocationFailed)?;
    selection
        .right
        .try_reserve(1)
        .map_err(|_| JoinError::AllocationFailed)?;
    selection.left.push(left);
    selection.right.push(right);
    Ok(())
}

/// Joins left probe keys to right build keys and returns only row selections.
/// Payload buffers are not copied unless `project_payload` is called.
pub fn hash_join(
    left_keys: &Column,
    right_keys: &Column,
    options: JoinOptions,
) -> Result<JoinResult, JoinError> {
    left_keys.validate()?;
    right_keys.validate()?;
    if left_keys.column_type() != right_keys.column_type() {
        return Err(JoinError::KeyTypeMismatch {
            left: left_keys.column_type(),
            right: right_keys.column_type(),
        });
    }
    if options.probe_batch_width == 0 {
        return Err(JoinError::InvalidProbeBatchWidth);
    }

    let mut table = BuildTable::new();
    let mut distinct_build_keys = 0usize;
    let mut duplicate_build_rows = 0usize;
    let mut null_right_rows = 0usize;

    for row in 0..right_keys.len() {
        if !right_keys.validity.is_valid(row) {
            checked_increment(&mut null_right_rows)?;
        }
        if let Some(key) =
            right_keys
                .data
                .key_at(&right_keys.validity, row, options.null_key_policy)
        {
            if table.insert(key, row)? {
                checked_increment(&mut duplicate_build_rows)?;
            } else {
                checked_increment(&mut distinct_build_keys)?;
            }
        }
    }

    let mut matched_build = Vec::new();
    matched_build
        .try_reserve_exact(right_keys.len())
        .map_err(|_| JoinError::AllocationFailed)?;
    matched_build.resize(right_keys.len(), false);

    let mut matches_by_build = if options.row_order == RowOrder::BuildThenProbe {
        let mut rows = Vec::new();
        rows.try_reserve_exact(right_keys.len())
            .map_err(|_| JoinError::AllocationFailed)?;
        rows.resize_with(right_keys.len(), Vec::new);
        Some(rows)
    } else {
        None
    };
    let mut unmatched_left_indices = Vec::new();
    let mut selection = SelectionVector::default();
    let mut matched_pairs = 0usize;
    let mut unmatched_left_rows = 0usize;
    let mut null_left_rows = 0usize;
    let mut probe_batches = 0usize;
    let mut batch_start = 0usize;

    while batch_start < left_keys.len() {
        checked_increment(&mut probe_batches)?;
        let batch_end = batch_start
            .saturating_add(options.probe_batch_width)
            .min(left_keys.len());

        for left_row in batch_start..batch_end {
            if !left_keys.validity.is_valid(left_row) {
                checked_increment(&mut null_left_rows)?;
            }
            let key = left_keys
                .data
                .key_at(&left_keys.validity, left_row, options.null_key_policy);
            let mut found_match = false;

            if let Some(key) = key {
                if let Some(build_rows) = table.lookup(key) {
                    found_match = true;
                    for &right_row in build_rows {
                        checked_increment(&mut matched_pairs)?;
                        matched_build[right_row] = true;
                        if let Some(by_build) = matches_by_build.as_mut() {
                            by_build[right_row]
                                .try_reserve(1)
                                .map_err(|_| JoinError::AllocationFailed)?;
                            by_build[right_row].push(left_row);
                        } else {
                            append_selection(&mut selection, Some(left_row), Some(right_row))?;
                        }
                    }
                }
            }

            if !found_match {
                checked_increment(&mut unmatched_left_rows)?;
                if options.kind != JoinKind::Inner {
                    if matches_by_build.is_some() {
                        unmatched_left_indices
                            .try_reserve(1)
                            .map_err(|_| JoinError::AllocationFailed)?;
                        unmatched_left_indices.push(left_row);
                    } else {
                        append_selection(&mut selection, Some(left_row), None)?;
                    }
                }
            }
        }

        batch_start = batch_end;
    }

    let matched_right_rows = matched_build.iter().filter(|matched| **matched).count();
    let unmatched_right_rows = right_keys
        .len()
        .checked_sub(matched_right_rows)
        .ok_or(JoinError::CardinalityOverflow)?;

    if let Some(by_build) = matches_by_build {
        for (right_row, left_rows) in by_build.into_iter().enumerate() {
            for left_row in left_rows {
                append_selection(&mut selection, Some(left_row), Some(right_row))?;
            }
            if options.kind == JoinKind::Full && !matched_build[right_row] {
                append_selection(&mut selection, None, Some(right_row))?;
            }
        }
        for left_row in unmatched_left_indices {
            append_selection(&mut selection, Some(left_row), None)?;
        }
    } else if options.kind == JoinKind::Full {
        for (right_row, matched) in matched_build.iter().copied().enumerate() {
            if !matched {
                append_selection(&mut selection, None, Some(right_row))?;
            }
        }
    }

    let output_rows = selection.len();
    let diagnostics = JoinDiagnostics {
        left_rows: left_keys.len(),
        right_rows: right_keys.len(),
        build_rows: right_keys.len(),
        distinct_build_keys,
        duplicate_build_rows,
        matched_pairs,
        unmatched_left_rows,
        unmatched_right_rows,
        output_rows,
        null_left_rows,
        null_right_rows,
        probe_batches,
        probe_batch_width: options.probe_batch_width,
        build_strategy: table.strategy(),
        key_type: left_keys.column_type(),
    };

    Ok(JoinResult {
        selection,
        diagnostics,
    })
}

/// Materializes selected payload columns with null validity for absent outer rows.
pub fn project_payload(
    left_payload: &[Column],
    right_payload: &[Column],
    selection: &SelectionVector,
) -> Result<Vec<Column>, JoinError> {
    if selection.left.len() != selection.right.len() {
        return Err(JoinError::SelectionLengthMismatch {
            left: selection.left.len(),
            right: selection.right.len(),
        });
    }

    let mut projected = Vec::new();
    let projected_columns = left_payload
        .len()
        .checked_add(right_payload.len())
        .ok_or(JoinError::CardinalityOverflow)?;
    projected
        .try_reserve_exact(projected_columns)
        .map_err(|_| JoinError::AllocationFailed)?;
    for source in left_payload {
        projected.push(project_column("left", source, &selection.left)?);
    }
    for source in right_payload {
        projected.push(project_column("right", source, &selection.right)?);
    }
    Ok(projected)
}

fn project_column(
    side: &str,
    source: &Column,
    rows: &[Option<usize>],
) -> Result<Column, JoinError> {
    source.validate()?;
    let mut data = source.data.empty_like(rows.len())?;
    let mut validity = ValidityMask::all_null(rows.len());

    for (output_row, selected_row) in rows.iter().copied().enumerate() {
        match selected_row {
            Some(source_row) => {
                if source_row >= source.len() {
                    return Err(JoinError::RowOutOfBounds {
                        row: source_row,
                        len: source.len(),
                    });
                }
                if source.validity.is_valid(source_row) {
                    data.append_from(&source.data, source_row)?;
                    validity.set_valid_unchecked(output_row, true);
                } else {
                    data.append_default();
                }
            }
            None => data.append_default(),
        }
    }

    Column::new(format!("{side}.{}", source.name), data, validity)
}
