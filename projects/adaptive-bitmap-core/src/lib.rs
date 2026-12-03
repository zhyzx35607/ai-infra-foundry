//! Adaptive compressed integer sets partitioned by the high 16 bits.
//!
//! The binary codec in [`codec`] is a project-specific format and is not Roaring wire compatible.

use std::collections::BTreeMap;
use std::fmt;

pub mod benchmarks;
pub mod codec;
pub mod container;

pub use container::{Container, Run, CONTAINER_BITS};

/// A bitmap keyed by the high 16 bits of each unsigned 32-bit value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BitmapSet {
    containers: BTreeMap<u16, Container>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetError {
    InvalidContainer { key: u16 },
}

impl fmt::Display for SetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidContainer { key } => {
                write!(f, "invalid or non-canonical container at key {key}")
            }
        }
    }
}

impl std::error::Error for SetError {}

impl BitmapSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a value, returning whether the set changed.
    pub fn insert(&mut self, value: u32) -> bool {
        let key = (value >> 16) as u16;
        let low = value as u16;
        self.containers
            .entry(key)
            .or_insert_with(Container::empty)
            .insert(low)
    }

    /// Removes a value, returning whether it was present.
    pub fn remove(&mut self, value: u32) -> bool {
        let key = (value >> 16) as u16;
        let low = value as u16;
        let Some(container) = self.containers.get_mut(&key) else {
            return false;
        };
        let removed = container.remove(low);
        if container.is_empty() {
            self.containers.remove(&key);
        }
        removed
    }

    pub fn contains(&self, value: u32) -> bool {
        self.containers
            .get(&((value >> 16) as u16))
            .is_some_and(|container| container.contains(value as u16))
    }

    pub fn cardinality(&self) -> u64 {
        self.containers
            .values()
            .map(|container| u64::from(container.cardinality()))
            .sum()
    }

    /// Counts values less than or equal to `value`.
    pub fn rank(&self, value: u32) -> u64 {
        let key = (value >> 16) as u16;
        let before: u64 = self
            .containers
            .range(..key)
            .map(|(_, container)| u64::from(container.cardinality()))
            .sum();
        before
            + self
                .containers
                .get(&key)
                .map_or(0, |c| u64::from(c.rank(value as u16)))
    }

    /// Returns the value at a zero-based sorted position.
    pub fn select(&self, index: u64) -> Option<u32> {
        let mut remaining = index;
        for (&key, container) in &self.containers {
            let size = u64::from(container.cardinality());
            if remaining < size {
                return container
                    .select(remaining as u32)
                    .map(|low| (u32::from(key) << 16) | u32::from(low));
            }
            remaining -= size;
        }
        None
    }

    pub fn iter_containers(&self) -> impl Iterator<Item = (u16, &Container)> {
        self.containers
            .iter()
            .map(|(&key, container)| (key, container))
    }

    /// Creates a set from ascending, nonempty, canonical containers.
    pub fn from_containers(containers: Vec<(u16, Container)>) -> Result<Self, SetError> {
        let mut result = Self::new();
        let mut previous = None;
        for (key, container) in containers {
            if previous.is_some_and(|prev| prev >= key)
                || container.is_empty()
                || !container.validate()
            {
                return Err(SetError::InvalidContainer { key });
            }
            previous = Some(key);
            result.containers.insert(key, container);
        }
        Ok(result)
    }

    pub fn union(&self, other: &Self) -> Self {
        let mut result = Self::new();
        for (&key, left) in &self.containers {
            let container = match other.containers.get(&key) {
                Some(right) => left.union(right),
                None => left.clone(),
            };
            if !container.is_empty() {
                result.containers.insert(key, container);
            }
        }
        for (&key, right) in &other.containers {
            if !self.containers.contains_key(&key) {
                result.containers.insert(key, right.clone());
            }
        }
        result
    }

    pub fn intersection(&self, other: &Self) -> Self {
        let mut result = Self::new();
        for (&key, left) in &self.containers {
            if let Some(right) = other.containers.get(&key) {
                let container = left.intersection(right);
                if !container.is_empty() {
                    result.containers.insert(key, container);
                }
            }
        }
        result
    }

    pub fn difference(&self, other: &Self) -> Self {
        let mut result = Self::new();
        for (&key, left) in &self.containers {
            let container = match other.containers.get(&key) {
                Some(right) => left.difference(right),
                None => left.clone(),
            };
            if !container.is_empty() {
                result.containers.insert(key, container);
            }
        }
        result
    }

    pub fn intersection_cardinality(&self, other: &Self) -> u64 {
        self.containers
            .iter()
            .filter_map(|(key, left)| {
                other
                    .containers
                    .get(key)
                    .map(|right| u64::from(left.intersection_cardinality(right)))
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::BitmapSet;

    #[test]
    fn high_key_boundaries_rank_select_and_set_kernels() {
        let mut left = BitmapSet::new();
        for value in [0, 65_536, u32::MAX] {
            assert!(left.insert(value));
        }
        let mut right = BitmapSet::new();
        for value in [65_535, 65_536] {
            assert!(right.insert(value));
        }

        assert_eq!(left.rank(0), 1);
        assert_eq!(left.rank(65_535), 1);
        assert_eq!(left.rank(65_536), 2);
        assert_eq!(left.rank(u32::MAX), 3);
        assert_eq!(left.select(0), Some(0));
        assert_eq!(left.select(1), Some(65_536));
        assert_eq!(left.select(2), Some(u32::MAX));
        assert_eq!(left.select(3), None);

        let union = left.union(&right);
        assert_eq!(union.cardinality(), 4);
        assert!(union.contains(65_535));
        assert!(union.contains(u32::MAX));
        let intersection = left.intersection(&right);
        assert_eq!(intersection.cardinality(), 1);
        assert!(intersection.contains(65_536));
        assert_eq!(left.intersection_cardinality(&right), 1);
        let difference = left.difference(&right);
        assert_eq!(difference.cardinality(), 2);
        assert!(difference.contains(0));
        assert!(difference.contains(u32::MAX));
    }
}
