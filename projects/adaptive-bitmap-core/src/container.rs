//! Adaptive low-16-bit containers used by the high-key bitmap set.

pub const CONTAINER_BITS: u32 = 65_536;
const BITMAP_WORDS: usize = (CONTAINER_BITS / u64::BITS) as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub start: u16,
    /// Number of values in the half-open interval `[start, start + len)`.
    pub len: u32,
}

impl Run {
    fn end(self) -> u32 {
        u32::from(self.start).saturating_add(self.len)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Container {
    Array(Vec<u16>),
    Bitmap(Vec<u64>),
    Run(Vec<Run>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Array,
    Run,
    Bitmap,
}

impl Default for Container {
    fn default() -> Self {
        Self::Array(Vec::new())
    }
}

impl Container {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn empty() -> Self {
        Self::new()
    }

    /// Build an adaptive container from arbitrary low-16-bit values.
    pub fn from_values<I>(values: I) -> Self
    where
        I: IntoIterator<Item = u16>,
    {
        let mut values: Vec<u16> = values.into_iter().collect();
        values.sort_unstable();
        values.dedup();
        Self::from_sorted(values)
    }

    /// Build an adaptive container from sorted, unique values. Unsorted input
    /// or duplicates are normalized to keep the resulting representation valid.
    pub fn from_sorted(mut values: Vec<u16>) -> Self {
        if !values.windows(2).all(|pair| pair[0] < pair[1]) {
            values.sort_unstable();
            values.dedup();
        }
        let count = values.len();
        let runs = runs_from_sorted(&values);
        match best_kind(count as u32, runs.len() as u32) {
            Kind::Array => Self::Array(values),
            Kind::Run => Self::Run(runs),
            Kind::Bitmap => {
                let mut words = vec![0; BITMAP_WORDS];
                for value in values {
                    set_bit(&mut words, value);
                }
                Self::Bitmap(words)
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::Array(values) => values.is_empty(),
            Self::Bitmap(words) => words.iter().all(|word| *word == 0),
            Self::Run(runs) => runs.is_empty(),
        }
    }

    pub fn cardinality(&self) -> u32 {
        match self {
            Self::Array(values) => values.len() as u32,
            Self::Bitmap(words) => words
                .iter()
                .fold(0u32, |count, word| count.saturating_add(word.count_ones())),
            Self::Run(runs) => runs
                .iter()
                .fold(0u32, |count, run| count.saturating_add(run.len)),
        }
    }

    pub fn contains(&self, value: u16) -> bool {
        match self {
            Self::Array(values) => values.binary_search(&value).is_ok(),
            Self::Bitmap(words) => get_bit(words, value),
            Self::Run(runs) => {
                let index = runs.partition_point(|run| run.start <= value);
                index > 0 && u32::from(value) < runs[index - 1].end()
            }
        }
    }

    /// Return the number of contained values less than or equal to `value`.
    pub fn rank(&self, value: u16) -> u32 {
        match self {
            Self::Array(values) => values.partition_point(|candidate| *candidate <= value) as u32,
            Self::Bitmap(words) => {
                let word_index = usize::from(value) / 64;
                let bit_index = u32::from(value) % 64;
                let before: u32 = words[..word_index]
                    .iter()
                    .map(|word| word.count_ones())
                    .sum();
                let through_value = if bit_index == 63 {
                    u64::MAX
                } else {
                    (1_u64 << (bit_index + 1)) - 1
                };
                before + (words[word_index] & through_value).count_ones()
            }
            Self::Run(runs) => {
                let index = runs.partition_point(|run| run.start <= value);
                let before: u32 = runs[..index.saturating_sub(1)]
                    .iter()
                    .map(|run| run.len)
                    .sum();
                if index == 0 {
                    0
                } else {
                    let previous = runs[index - 1];
                    if u32::from(value) < previous.end() {
                        before + (u32::from(value) - u32::from(previous.start) + 1)
                    } else {
                        before + previous.len
                    }
                }
            }
        }
    }

    /// Return the zero-based `index`th value, or `None` when it is out of range.
    pub fn select(&self, mut index: u32) -> Option<u16> {
        match self {
            Self::Array(values) => values.get(index as usize).copied(),
            Self::Bitmap(words) => {
                for (word_index, original) in words.iter().copied().enumerate() {
                    let count = original.count_ones();
                    if index >= count {
                        index -= count;
                        continue;
                    }
                    let mut word = original;
                    for _ in 0..index {
                        word &= word - 1;
                    }
                    let value = word_index as u32 * 64 + word.trailing_zeros();
                    return u16::try_from(value).ok();
                }
                None
            }
            Self::Run(runs) => {
                for run in runs {
                    if index < run.len {
                        let value = u32::from(run.start) + index;
                        return u16::try_from(value).ok();
                    }
                    index -= run.len;
                }
                None
            }
        }
    }

    /// Insert a value. Returns `true` only when the set changed.
    pub fn insert(&mut self, value: u16) -> bool {
        let inserted = match self {
            Self::Array(values) => match values.binary_search(&value) {
                Ok(_) => false,
                Err(index) => {
                    values.insert(index, value);
                    true
                }
            },
            Self::Bitmap(words) => {
                let word = &mut words[usize::from(value) / 64];
                let mask = 1_u64 << (u32::from(value) % 64);
                let changed = *word & mask == 0;
                *word |= mask;
                changed
            }
            Self::Run(runs) => insert_run(runs, value),
        };
        if inserted {
            self.rebalance();
        }
        inserted
    }

    /// Remove a value. Returns `true` only when the set changed.
    pub fn remove(&mut self, value: u16) -> bool {
        let removed = match self {
            Self::Array(values) => match values.binary_search(&value) {
                Ok(index) => {
                    values.remove(index);
                    true
                }
                Err(_) => false,
            },
            Self::Bitmap(words) => {
                let word = &mut words[usize::from(value) / 64];
                let mask = 1_u64 << (u32::from(value) % 64);
                let changed = *word & mask != 0;
                *word &= !mask;
                changed
            }
            Self::Run(runs) => remove_run(runs, value),
        };
        if removed {
            self.rebalance();
        }
        removed
    }

    pub fn union(&self, other: &Self) -> Self {
        if self.has_bitmap() || other.has_bitmap() {
            return self.bitmap_binary(other, BitOp::Union);
        }
        match (self, other) {
            (Self::Array(left), Self::Array(right)) => {
                Self::from_sorted(merge_arrays(left, right, BitOp::Union))
            }
            (Self::Run(left), Self::Run(right)) => Self::from_runs(union_runs(left, right)),
            (Self::Array(values), Self::Run(runs)) | (Self::Run(runs), Self::Array(values)) => {
                Self::from_runs(union_runs(&runs_from_sorted(values), runs))
            }
            _ => unreachable!("bitmap cases are handled above"),
        }
    }

    pub fn intersection(&self, other: &Self) -> Self {
        if self.has_bitmap() || other.has_bitmap() {
            return self.bitmap_binary(other, BitOp::Intersection);
        }
        match (self, other) {
            (Self::Array(left), Self::Array(right)) => {
                Self::from_sorted(merge_arrays(left, right, BitOp::Intersection))
            }
            (Self::Run(left), Self::Run(right)) => Self::from_runs(intersect_runs(left, right)),
            (Self::Array(values), Self::Run(runs)) | (Self::Run(runs), Self::Array(values)) => {
                let selected = values
                    .iter()
                    .copied()
                    .filter(|value| run_contains(runs, *value))
                    .collect();
                Self::from_sorted(selected)
            }
            _ => unreachable!("bitmap cases are handled above"),
        }
    }

    pub fn difference(&self, other: &Self) -> Self {
        if self.has_bitmap() || other.has_bitmap() {
            return self.bitmap_binary(other, BitOp::Difference);
        }
        match (self, other) {
            (Self::Array(left), Self::Array(right)) => {
                Self::from_sorted(merge_arrays(left, right, BitOp::Difference))
            }
            (Self::Run(left), Self::Run(right)) => Self::from_runs(difference_runs(left, right)),
            (Self::Array(values), Self::Run(runs)) => Self::from_sorted(
                values
                    .iter()
                    .copied()
                    .filter(|value| !run_contains(runs, *value))
                    .collect(),
            ),
            (Self::Run(runs), Self::Array(values)) => {
                Self::from_runs(difference_run_array(runs, values))
            }
            _ => unreachable!("bitmap cases are handled above"),
        }
    }

    pub fn intersection_cardinality(&self, other: &Self) -> u32 {
        if self.has_bitmap() || other.has_bitmap() {
            let left = self.as_bitmap_words();
            let right = other.as_bitmap_words();
            return left
                .iter()
                .zip(right.iter())
                .map(|(a, b)| (a & b).count_ones())
                .sum();
        }
        match (self, other) {
            (Self::Array(left), Self::Array(right)) => {
                let (mut i, mut j, mut count) = (0, 0, 0);
                while i < left.len() && j < right.len() {
                    match left[i].cmp(&right[j]) {
                        std::cmp::Ordering::Less => i += 1,
                        std::cmp::Ordering::Greater => j += 1,
                        std::cmp::Ordering::Equal => {
                            count += 1;
                            i += 1;
                            j += 1;
                        }
                    }
                }
                count
            }
            (Self::Run(left), Self::Run(right)) => {
                let (mut i, mut j, mut count) = (0, 0, 0);
                while i < left.len() && j < right.len() {
                    let start = u32::from(left[i].start).max(u32::from(right[j].start));
                    let end = left[i].end().min(right[j].end());
                    count += end.saturating_sub(start);
                    if left[i].end() <= right[j].end() {
                        i += 1;
                    } else {
                        j += 1;
                    }
                }
                count
            }
            (Self::Array(values), Self::Run(runs)) | (Self::Run(runs), Self::Array(values)) => {
                values
                    .iter()
                    .filter(|value| run_contains(runs, **value))
                    .count() as u32
            }
            _ => unreachable!("bitmap cases are handled above"),
        }
    }

    /// Check structural invariants and verify that this is the minimum-cost
    /// representation selected by the deterministic cost rule.
    pub fn validate(&self) -> bool {
        let (count, run_count, structurally_valid) = match self {
            Self::Array(values) => {
                if values.len() > CONTAINER_BITS as usize {
                    return false;
                }
                (
                    values.len() as u32,
                    runs_from_sorted(values).len() as u32,
                    values.windows(2).all(|pair| pair[0] < pair[1]),
                )
            }
            Self::Bitmap(words) => {
                if words.len() != BITMAP_WORDS {
                    return false;
                }
                (
                    words.iter().map(|word| word.count_ones()).sum(),
                    bitmap_run_count(words),
                    true,
                )
            }
            Self::Run(runs) => {
                let valid = runs.iter().enumerate().all(|(index, run)| {
                    run.len > 0
                        && run.end() <= CONTAINER_BITS
                        && (index == 0 || runs[index - 1].end() < u32::from(run.start))
                });
                if !valid {
                    return false;
                }
                let Some(count) = runs
                    .iter()
                    .try_fold(0u32, |sum, run| sum.checked_add(run.len))
                else {
                    return false;
                };
                (count, runs.len() as u32, true)
            }
        };
        structurally_valid && self.kind() == best_kind(count, run_count)
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Array(_) => Kind::Array,
            Self::Run(_) => Kind::Run,
            Self::Bitmap(_) => Kind::Bitmap,
        }
    }

    fn has_bitmap(&self) -> bool {
        matches!(self, Self::Bitmap(_))
    }

    fn bitmap_binary(&self, other: &Self, op: BitOp) -> Self {
        let left = self.as_bitmap_words();
        let right = other.as_bitmap_words();
        let words = left
            .iter()
            .zip(right.iter())
            .map(|(a, b)| match op {
                BitOp::Union => a | b,
                BitOp::Intersection => a & b,
                BitOp::Difference => a & !b,
            })
            .collect();
        Self::from_bitmap_words(words)
    }

    fn as_bitmap_words(&self) -> Vec<u64> {
        match self {
            Self::Bitmap(words) => words.clone(),
            Self::Array(values) => {
                let mut words = vec![0; BITMAP_WORDS];
                for &value in values {
                    set_bit(&mut words, value);
                }
                words
            }
            Self::Run(runs) => {
                let mut words = vec![0; BITMAP_WORDS];
                for &run in runs {
                    set_range(&mut words, u32::from(run.start), run.end());
                }
                words
            }
        }
    }

    fn from_bitmap_words(words: Vec<u64>) -> Self {
        debug_assert_eq!(words.len(), BITMAP_WORDS);
        let count: u32 = words.iter().map(|word| word.count_ones()).sum();
        let run_count = bitmap_run_count(&words);
        match best_kind(count, run_count) {
            Kind::Bitmap => Self::Bitmap(words),
            Kind::Array => {
                let mut values = Vec::with_capacity(count as usize);
                for (word_index, word) in words.iter().copied().enumerate() {
                    let mut remaining = word;
                    while remaining != 0 {
                        let bit = remaining.trailing_zeros();
                        values.push((word_index as u32 * 64 + bit) as u16);
                        remaining &= remaining - 1;
                    }
                }
                Self::Array(values)
            }
            Kind::Run => Self::Run(runs_from_bitmap(&words)),
        }
    }

    fn from_runs(runs: Vec<Run>) -> Self {
        debug_assert!(runs.iter().enumerate().all(|(index, run)| {
            run.len > 0
                && run.end() <= CONTAINER_BITS
                && (index == 0 || runs[index - 1].end() < u32::from(run.start))
        }));
        let count: u32 = runs.iter().map(|run| run.len).sum();
        match best_kind(count, runs.len() as u32) {
            Kind::Run => Self::Run(runs),
            Kind::Array => {
                let mut values = Vec::with_capacity(count as usize);
                for run in runs {
                    for value in u32::from(run.start)..run.end() {
                        values.push(value as u16);
                    }
                }
                Self::Array(values)
            }
            Kind::Bitmap => {
                let mut words = vec![0; BITMAP_WORDS];
                for run in runs {
                    set_range(&mut words, u32::from(run.start), run.end());
                }
                Self::Bitmap(words)
            }
        }
    }

    fn rebalance(&mut self) {
        let kind = match self {
            Self::Array(values) => {
                best_kind(values.len() as u32, runs_from_sorted(values).len() as u32)
            }
            Self::Bitmap(words) => best_kind(
                words.iter().map(|word| word.count_ones()).sum(),
                bitmap_run_count(words),
            ),
            Self::Run(runs) => best_kind(runs.iter().map(|run| run.len).sum(), runs.len() as u32),
        };
        if self.kind() == kind {
            return;
        }
        let replacement = match std::mem::replace(self, Self::Array(Vec::new())) {
            Self::Array(values) => Self::from_sorted(values),
            Self::Bitmap(words) => Self::from_bitmap_words(words),
            Self::Run(runs) => Self::from_runs(runs),
        };
        *self = replacement;
    }
}

#[derive(Clone, Copy)]
enum BitOp {
    Union,
    Intersection,
    Difference,
}

fn best_kind(cardinality: u32, run_count: u32) -> Kind {
    // Tie order is Array, Run, Bitmap, keeping the rule stable across platforms.
    let array = (u64::from(cardinality) * 2, 0_u8, Kind::Array);
    let run = (u64::from(run_count) * 6, 1_u8, Kind::Run);
    let bitmap = (u64::from(BITMAP_WORDS as u32) * 8, 2_u8, Kind::Bitmap);
    [array, run, bitmap]
        .into_iter()
        .min_by_key(|candidate| (candidate.0, candidate.1))
        .expect("candidate set is nonempty")
        .2
}

fn runs_from_sorted(values: &[u16]) -> Vec<Run> {
    let mut runs = Vec::new();
    for &value in values {
        if let Some(last) = runs.last_mut() {
            let last: &mut Run = last;
            if last.end() == u32::from(value) {
                last.len += 1;
                continue;
            }
        }
        runs.push(Run {
            start: value,
            len: 1,
        });
    }
    runs
}

fn runs_from_bitmap(words: &[u64]) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for (word_index, word) in words.iter().copied().enumerate() {
        let mut remaining = word;
        while remaining != 0 {
            let bit = remaining.trailing_zeros();
            let value = word_index as u32 * 64 + bit;
            if let Some(last) = runs.last_mut() {
                if last.end() == value {
                    last.len += 1;
                } else {
                    runs.push(Run {
                        start: value as u16,
                        len: 1,
                    });
                }
            } else {
                runs.push(Run {
                    start: value as u16,
                    len: 1,
                });
            }
            remaining &= remaining - 1;
        }
    }
    runs
}

fn bitmap_run_count(words: &[u64]) -> u32 {
    let mut count = 0;
    let mut previous_high_bit = 0_u64;
    for &word in words {
        let starts = word & !((word << 1) | previous_high_bit);
        count += starts.count_ones();
        previous_high_bit = word >> 63;
    }
    count
}

fn set_bit(words: &mut [u64], value: u16) {
    words[usize::from(value) / 64] |= 1_u64 << (u32::from(value) % 64);
}

fn get_bit(words: &[u64], value: u16) -> bool {
    words[usize::from(value) / 64] & (1_u64 << (u32::from(value) % 64)) != 0
}

fn set_range(words: &mut [u64], start: u32, end: u32) {
    if start >= end {
        return;
    }
    let first_word = (start / 64) as usize;
    let last_word = ((end - 1) / 64) as usize;
    for (word_index, word) in words
        .iter_mut()
        .enumerate()
        .take(last_word + 1)
        .skip(first_word)
    {
        let low = if word_index == first_word {
            start % 64
        } else {
            0
        };
        let high = if word_index == last_word {
            (end - 1) % 64 + 1
        } else {
            64
        };
        let lower_mask = u64::MAX << low;
        let upper_mask = if high == 64 {
            u64::MAX
        } else {
            (1_u64 << high) - 1
        };
        *word |= lower_mask & upper_mask;
    }
}

fn insert_run(runs: &mut Vec<Run>, value: u16) -> bool {
    let value32 = u32::from(value);
    let index = runs.partition_point(|run| run.start <= value);
    let left = index.checked_sub(1);
    if left.is_some_and(|left_index| value32 < runs[left_index].end()) {
        return false;
    }
    let joins_left = left.is_some_and(|left_index| runs[left_index].end() == value32);
    let joins_right = index < runs.len() && u32::from(runs[index].start) == value32 + 1;
    match (joins_left, joins_right) {
        (true, true) => {
            let right_len = runs[index].len;
            runs[left.expect("left run exists")].len += right_len + 1;
            runs.remove(index);
        }
        (true, false) => runs[left.expect("left run exists")].len += 1,
        (false, true) => {
            runs[index].start = value;
            runs[index].len += 1;
        }
        (false, false) => runs.insert(
            index,
            Run {
                start: value,
                len: 1,
            },
        ),
    }
    true
}

fn remove_run(runs: &mut Vec<Run>, value: u16) -> bool {
    let value32 = u32::from(value);
    let index = runs.partition_point(|run| run.start <= value);
    if index == 0 || value32 >= runs[index - 1].end() {
        return false;
    }
    let run_index = index - 1;
    let run = runs[run_index];
    let left_len = value32 - u32::from(run.start);
    let right_len = run.end() - value32 - 1;
    match (left_len, right_len) {
        (0, 0) => {
            runs.remove(run_index);
        }
        (0, _) => {
            runs[run_index].start = value + 1;
            runs[run_index].len = right_len;
        }
        (_, 0) => runs[run_index].len = left_len,
        (_, _) => {
            runs[run_index].len = left_len;
            runs.insert(
                run_index + 1,
                Run {
                    start: value + 1,
                    len: right_len,
                },
            );
        }
    }
    true
}

fn merge_arrays(left: &[u16], right: &[u16], op: BitOp) -> Vec<u16> {
    let mut output = Vec::with_capacity(match op {
        BitOp::Union => left.len() + right.len(),
        BitOp::Intersection => left.len().min(right.len()),
        BitOp::Difference => left.len(),
    });
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        match left[i].cmp(&right[j]) {
            std::cmp::Ordering::Less => {
                if !matches!(op, BitOp::Intersection) {
                    output.push(left[i]);
                }
                i += 1;
            }
            std::cmp::Ordering::Equal => {
                if matches!(op, BitOp::Union | BitOp::Intersection) {
                    output.push(left[i]);
                }
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Greater => {
                if matches!(op, BitOp::Union) {
                    output.push(right[j]);
                }
                j += 1;
            }
        }
    }
    if !matches!(op, BitOp::Intersection) {
        output.extend_from_slice(&left[i..]);
    }
    if matches!(op, BitOp::Union) {
        output.extend_from_slice(&right[j..]);
    }
    output
}

fn run_contains(runs: &[Run], value: u16) -> bool {
    let index = runs.partition_point(|run| run.start <= value);
    index > 0 && u32::from(value) < runs[index - 1].end()
}

fn union_runs(left: &[Run], right: &[Run]) -> Vec<Run> {
    let mut output: Vec<Run> = Vec::with_capacity(left.len() + right.len());
    let (mut i, mut j) = (0, 0);
    while i < left.len() || j < right.len() {
        let next = if j == right.len() || (i < left.len() && left[i].start <= right[j].start) {
            let value = left[i];
            i += 1;
            value
        } else {
            let value = right[j];
            j += 1;
            value
        };
        if let Some(last) = output.last_mut() {
            let last_end = last.end();
            if u32::from(next.start) <= last_end {
                let end = last_end.max(next.end());
                last.len = end - u32::from(last.start);
                continue;
            }
        }
        output.push(next);
    }
    output
}

fn intersect_runs(left: &[Run], right: &[Run]) -> Vec<Run> {
    let mut output = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        let start = u32::from(left[i].start).max(u32::from(right[j].start));
        let end = left[i].end().min(right[j].end());
        if start < end {
            output.push(Run {
                start: start as u16,
                len: end - start,
            });
        }
        if left[i].end() <= right[j].end() {
            i += 1;
        } else {
            j += 1;
        }
    }
    output
}

fn difference_runs(left: &[Run], right: &[Run]) -> Vec<Run> {
    let mut output = Vec::new();
    let mut j = 0;
    for left_run in left {
        let end = left_run.end();
        let mut cursor = u32::from(left_run.start);
        while j < right.len() && right[j].end() <= cursor {
            j += 1;
        }
        let mut k = j;
        while k < right.len() && u32::from(right[k].start) < end {
            let subtract_start = u32::from(right[k].start);
            if subtract_start > cursor {
                output.push(Run {
                    start: cursor as u16,
                    len: subtract_start.min(end) - cursor,
                });
            }
            cursor = cursor.max(right[k].end());
            if cursor >= end {
                break;
            }
            k += 1;
        }
        if cursor < end {
            output.push(Run {
                start: cursor as u16,
                len: end - cursor,
            });
        }
    }
    output
}

fn difference_run_array(runs: &[Run], values: &[u16]) -> Vec<Run> {
    let mut output = Vec::new();
    let mut value_index = 0;
    for run in runs {
        let start = u32::from(run.start);
        let end = run.end();
        while value_index < values.len() && u32::from(values[value_index]) < start {
            value_index += 1;
        }
        let mut cursor = start;
        while value_index < values.len() && u32::from(values[value_index]) < end {
            let value = u32::from(values[value_index]);
            if cursor < value {
                output.push(Run {
                    start: cursor as u16,
                    len: value - cursor,
                });
            }
            cursor = value + 1;
            value_index += 1;
        }
        if cursor < end {
            output.push(Run {
                start: cursor as u16,
                len: end - cursor,
            });
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{Container, Run, CONTAINER_BITS};

    #[test]
    fn mutation_rank_select_and_full_domain_boundaries() {
        let mut container = Container::new();
        assert!(container.insert(0));
        assert!(container.insert(u16::MAX));
        assert!(!container.insert(0));
        assert_eq!(container.rank(0), 1);
        assert_eq!(container.rank(u16::MAX), 2);
        assert_eq!(container.select(0), Some(0));
        assert_eq!(container.select(1), Some(u16::MAX));
        assert_eq!(container.select(2), None);
        assert!(container.remove(0));
        assert!(!container.remove(0));

        let full = Container::Run(vec![Run {
            start: 0,
            len: CONTAINER_BITS,
        }]);
        assert!(full.validate());
        assert_eq!(full.cardinality(), CONTAINER_BITS);
        assert_eq!(full.rank(u16::MAX), CONTAINER_BITS);
        assert_eq!(full.select(CONTAINER_BITS - 1), Some(u16::MAX));
    }

    #[test]
    fn conversion_and_mutation_rebalance_to_smallest_payload() {
        let values = (1000..5000).collect::<Vec<u16>>();
        let mut run = Container::from_sorted(values);
        assert!(matches!(run, Container::Run(_)));
        assert!(run.validate());
        assert!(run.remove(2500));
        assert!(matches!(run, Container::Run(_)));
        assert!(run.insert(2500));
        assert!(run.validate());

        let dense = Container::from_values((0..65_536).step_by(2).map(|value| value as u16));
        assert!(matches!(dense, Container::Bitmap(_)));
        assert!(dense.validate());
    }

    #[test]
    fn cross_representation_operations_match_expected_sets() {
        let array = Container::from_values([1, 4, 7, 65_535]);
        let run = Container::from_values(3..=8);
        let bitmap = Container::from_values((0..10_000).step_by(2).map(|value| value as u16));

        assert_eq!(array.intersection(&run), Container::from_values([4, 7]));
        assert_eq!(array.intersection_cardinality(&run), 2);
        assert_eq!(array.difference(&run), Container::from_values([1, 65_535]));
        assert_eq!(
            run.union(&array),
            Container::from_values([1, 3, 4, 5, 6, 7, 8, 65_535])
        );
        assert_eq!(bitmap.intersection(&array), Container::from_values([4]));
        assert_eq!(
            bitmap.difference(&run),
            Container::from_values([0, 2]).union(&Container::from_values(
                (10..10_000).step_by(2).map(|value| value as u16)
            ))
        );
    }

    #[test]
    fn run_kernels_split_and_coalesce_at_boundaries() {
        let left = Container::Run(vec![Run { start: 0, len: 10 }, Run { start: 20, len: 5 }]);
        let right = Container::Run(vec![Run { start: 5, len: 20 }]);
        assert_eq!(
            left.intersection(&right),
            Container::from_values(5..10).union(&Container::from_values(20..25))
        );
        assert_eq!(left.difference(&right), Container::from_values(0..5));
        assert_eq!(left.union(&right), Container::from_values(0..25));
    }

    #[test]
    fn rejects_run_lengths_outside_the_low_key_domain_without_overflow() {
        let malformed = Container::Run(vec![Run {
            start: 1,
            len: u32::MAX,
        }]);
        assert!(!malformed.validate());
        assert!(crate::BitmapSet::from_containers(vec![(0, malformed)]).is_err());
    }
}
