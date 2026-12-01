//! Bounded multi-producer, multi-consumer queues for correctness and contention experiments.
use std::cell::UnsafeCell;
use std::fmt;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueError {
    ZeroCapacity,
    CapacityTooLarge,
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
    Closed(T),
}

/// Nonblocking bounded MPMC queue. A successful pop linearizes before any later pop;
/// concurrent producers are ordered by their successful reservation, not by payload value.
pub trait BoundedQueue<T>: Send + Sync {
    fn capacity(&self) -> usize;
    fn try_push(&self, value: T) -> Result<(), PushError<T>>;
    fn try_pop(&self) -> Option<T>;
    fn close(&self);
    fn is_closed(&self) -> bool;
}

/// Mutex-protected FIFO baseline. Close rejects future pushes while existing items drain.
pub struct MutexQueue<T> {
    capacity: usize,
    state: Mutex<State<T>>,
}
struct State<T> {
    items: std::collections::VecDeque<T>,
    closed: bool,
}
impl<T> MutexQueue<T> {
    pub fn new(capacity: usize) -> Result<Self, QueueError> {
        validate_capacity(capacity)?;
        Ok(Self {
            capacity,
            state: Mutex::new(State {
                items: std::collections::VecDeque::with_capacity(capacity),
                closed: false,
            }),
        })
    }
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
impl<T: Send> BoundedQueue<T> for MutexQueue<T> {
    fn capacity(&self) -> usize {
        self.capacity
    }
    fn try_push(&self, value: T) -> Result<(), PushError<T>> {
        let mut s = self.lock();
        if s.closed {
            return Err(PushError::Closed(value));
        }
        if s.items.len() == self.capacity {
            return Err(PushError::Full(value));
        }
        s.items.push_back(value);
        Ok(())
    }
    fn try_pop(&self) -> Option<T> {
        self.lock().items.pop_front()
    }
    fn close(&self) {
        self.lock().closed = true;
    }
    fn is_closed(&self) -> bool {
        self.lock().closed
    }
}

fn validate_capacity(cap: usize) -> Result<(), QueueError> {
    if cap == 0 {
        return Err(QueueError::ZeroCapacity);
    }
    if cap > isize::MAX as usize
        || cap > usize::MAX / 2
        || cap > (isize::MAX as usize) / std::mem::size_of::<Slot<usize>>()
    {
        return Err(QueueError::CapacityTooLarge);
    }
    Ok(())
}

struct Slot<T> {
    sequence: AtomicUsize,
    value: UnsafeCell<MaybeUninit<T>>,
}
// Access to value is exclusive to the producer/consumer owning the slot sequence.
unsafe impl<T: Send> Sync for Slot<T> {}
unsafe impl<T: Send> Send for Slot<T> {}

/// Vyukov-style bounded sequence ring. Capacity may be any positive size (not only a power
/// of two). Reservation counters use wrapping arithmetic; capacity is limited so signed
/// sequence differences remain unambiguous. Acquire observes slot publication/release;
/// Release publishes initialized values and makes consumed slots reusable. Relaxed CAS
/// only arbitrates unique positions and carries no payload synchronization itself.
pub struct RingQueue<T> {
    slots: Box<[Slot<T>]>,
    capacity: usize,
    enqueue: AtomicUsize,
    dequeue: AtomicUsize,
    closed: AtomicBool,
}
impl<T> RingQueue<T> {
    pub fn new(capacity: usize) -> Result<Self, QueueError> {
        validate_capacity(capacity)?;
        let slots = (0..capacity)
            .map(|i| Slot {
                sequence: AtomicUsize::new(i),
                value: UnsafeCell::new(MaybeUninit::uninit()),
            })
            .collect();
        Ok(Self {
            slots,
            capacity,
            enqueue: AtomicUsize::new(0),
            dequeue: AtomicUsize::new(0),
            closed: AtomicBool::new(false),
        })
    }
}
impl<T> Drop for RingQueue<T> {
    fn drop(&mut self) {
        let mut pos = *self.dequeue.get_mut();
        let end = *self.enqueue.get_mut();
        while pos != end {
            let slot = &self.slots[pos % self.capacity];
            if slot.sequence.load(Ordering::Relaxed) == pos.wrapping_add(1) {
                // No threads can access the queue during Drop; this sequence denotes a live value.
                unsafe {
                    (*slot.value.get()).assume_init_drop();
                }
            }
            pos = pos.wrapping_add(1);
        }
    }
}
unsafe impl<T: Send> Send for RingQueue<T> {}
unsafe impl<T: Send> Sync for RingQueue<T> {}
impl<T: Send> BoundedQueue<T> for RingQueue<T> {
    fn capacity(&self) -> usize {
        self.capacity
    }
    fn try_push(&self, value: T) -> Result<(), PushError<T>> {
        let mut pos = self.enqueue.load(Ordering::Relaxed);
        loop {
            if self.closed.load(Ordering::Acquire) {
                return Err(PushError::Closed(value));
            }
            let slot = &self.slots[pos % self.capacity];
            let seq = slot.sequence.load(Ordering::Acquire);
            let diff = (seq.wrapping_sub(pos) as isize) as i64;
            if diff == 0 {
                match self.enqueue.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        unsafe {
                            (*slot.value.get()).write(value);
                        }
                        slot.sequence.store(pos.wrapping_add(1), Ordering::Release);
                        return Ok(());
                    }
                    Err(actual) => pos = actual,
                }
            } else if diff < 0 {
                return Err(PushError::Full(value));
            } else {
                pos = self.enqueue.load(Ordering::Relaxed);
            }
        }
    }
    fn try_pop(&self) -> Option<T> {
        let mut pos = self.dequeue.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[pos % self.capacity];
            let seq = slot.sequence.load(Ordering::Acquire);
            let diff = (seq.wrapping_sub(pos.wrapping_add(1)) as isize) as i64;
            if diff == 0 {
                match self.dequeue.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        let value = unsafe { (*slot.value.get()).assume_init_read() };
                        slot.sequence
                            .store(pos.wrapping_add(self.capacity), Ordering::Release);
                        return Some(value);
                    }
                    Err(actual) => pos = actual,
                }
            } else if diff < 0 {
                return None;
            } else {
                pos = self.dequeue.load(Ordering::Relaxed);
            }
        }
    }
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capacity_full_empty_close_and_fifo() {
        assert_eq!(
            RingQueue::<u8>::new(0).err(),
            Some(QueueError::ZeroCapacity)
        );
        let mutex = MutexQueue::new(2).unwrap();
        let ring = RingQueue::new(2).unwrap();
        for queue in [
            &mutex as &dyn BoundedQueue<u8>,
            &ring as &dyn BoundedQueue<u8>,
        ] {
            assert_eq!(queue.try_pop(), None);
            queue.try_push(1).unwrap();
            queue.try_push(2).unwrap();
            assert_eq!(queue.try_push(3), Err(PushError::Full(3)));
            assert_eq!(queue.try_pop(), Some(1));
            assert_eq!(queue.try_pop(), Some(2));
            queue.close();
            assert_eq!(queue.try_push(4), Err(PushError::Closed(4)));
        }
    }
    #[test]
    fn ring_transfers_non_power_of_two_capacity() {
        let q = RingQueue::new(3).unwrap();
        for n in 0..1000 {
            q.try_push(n).unwrap();
            assert_eq!(q.try_pop(), Some(n));
        }
    }
}
