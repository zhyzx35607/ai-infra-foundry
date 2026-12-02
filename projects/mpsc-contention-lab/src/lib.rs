//! Bounded MPSC strategies and deterministic workload generation.
use std::collections::VecDeque;
use std::fmt;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Strategy {
    Mutex,
    Spin,
}

impl Strategy {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mutex => "mutex",
            Self::Spin => "spin",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueError {
    ZeroCapacity,
}

impl fmt::Display for QueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for QueueError {}

#[derive(Debug, PartialEq, Eq)]
pub enum PushError<T> {
    Full(T),
}

/// Nonblocking bounded FIFO. `try_push` returns ownership of a value when full.
pub trait BoundedMpsc<T>: Send + Sync {
    fn capacity(&self) -> usize;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn try_push(&self, value: T) -> Result<(), PushError<T>>;
    fn try_pop(&self) -> Option<T>;
}

/// An item annotated with its enqueue timestamp for queue-wait measurements.
#[derive(Debug)]
pub struct Timed<T> {
    pub enqueued_at: Instant,
    pub value: T,
}

/// Selects a synchronization strategy over the same bounded FIFO semantics.
pub struct Queue<T> {
    capacity: usize,
    strategy: Strategy,
    items: Mutex<VecDeque<T>>,
}

impl<T> Queue<T> {
    pub fn new(capacity: usize, strategy: Strategy) -> Result<Self, QueueError> {
        if capacity == 0 {
            return Err(QueueError::ZeroCapacity);
        }
        Ok(Self {
            capacity,
            strategy,
            items: Mutex::new(VecDeque::with_capacity(capacity)),
        })
    }

    pub fn strategy(&self) -> Strategy {
        self.strategy
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<T>> {
        match self.strategy {
            Strategy::Mutex => self
                .items
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            Strategy::Spin => loop {
                match self.items.try_lock() {
                    Ok(guard) => break guard,
                    Err(std::sync::TryLockError::Poisoned(error)) => break error.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => std::hint::spin_loop(),
                }
            },
        }
    }
}

impl<T: Send> BoundedMpsc<T> for Queue<T> {
    fn capacity(&self) -> usize {
        self.capacity
    }

    fn len(&self) -> usize {
        self.lock().len()
    }

    fn try_push(&self, value: T) -> Result<(), PushError<T>> {
        let mut items = self.lock();
        if items.len() == self.capacity {
            return Err(PushError::Full(value));
        }
        items.push_back(value);
        Ok(())
    }

    fn try_pop(&self) -> Option<T> {
        self.lock().pop_front()
    }
}

/// Stable SplitMix64 stream used for reproducible choices, independent of platform RNGs.
#[derive(Clone, Debug)]
pub struct SeededWorkload {
    state: u64,
}

impl SeededWorkload {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E3779B97F4A7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D049BB133111EB);
        value ^ (value >> 31)
    }

    pub fn payload(&mut self, size: usize) -> Vec<u8> {
        (0..size).map(|_| self.next_u64() as u8).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_fifo_and_full_value_recovery() {
        for strategy in [Strategy::Mutex, Strategy::Spin] {
            let queue = Queue::new(2, strategy).unwrap();
            assert_eq!(queue.try_pop(), None);
            queue.try_push(4).unwrap();
            queue.try_push(5).unwrap();
            assert_eq!(queue.try_push(6), Err(PushError::Full(6)));
            assert_eq!(queue.len(), queue.capacity());
            assert_eq!(queue.try_pop(), Some(4));
            assert_eq!(queue.try_pop(), Some(5));
        }
        assert_eq!(
            Queue::<u8>::new(0, Strategy::Mutex).err(),
            Some(QueueError::ZeroCapacity)
        );
    }

    #[test]
    fn seeded_streams_repeat_exactly() {
        let mut left = SeededWorkload::new(42);
        let mut right = SeededWorkload::new(42);
        assert_eq!(left.payload(32), right.payload(32));
    }
}
