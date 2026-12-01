use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

#[derive(Debug, PartialEq, Eq)]
pub enum EnqueueError<T> {
    Full(T),
}

#[derive(Debug, PartialEq, Eq)]
pub enum DequeueError {
    Empty,
}

struct Slot<T> {
    sequence: AtomicUsize,
    value: UnsafeCell<MaybeUninit<T>>,
}

unsafe impl<T: Send> Sync for Slot<T> {}

pub struct ArrayQueue<T> {
    slots: Box<[Slot<T>]>,
    capacity: usize,
    enqueue: AtomicUsize,
    dequeue: AtomicUsize,
}

unsafe impl<T: Send> Send for ArrayQueue<T> {}
unsafe impl<T: Send> Sync for ArrayQueue<T> {}

impl<T> ArrayQueue<T> {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "capacity must be positive");
        let slots = (0..capacity)
            .map(|sequence| Slot {
                sequence: AtomicUsize::new(sequence),
                value: UnsafeCell::new(MaybeUninit::uninit()),
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            capacity,
            enqueue: AtomicUsize::new(0),
            dequeue: AtomicUsize::new(0),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn try_enqueue(&self, value: T) -> Result<(), EnqueueError<T>> {
        let mut position = self.enqueue.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[position % self.capacity];
            let sequence = slot.sequence.load(Ordering::Acquire);
            let difference = sequence.wrapping_sub(position) as isize;
            if difference == 0 {
                match self.enqueue.compare_exchange_weak(
                    position,
                    position.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        // The producer owns this slot until it publishes the next sequence.
                        unsafe {
                            (*slot.value.get()).write(value);
                        }
                        slot.sequence
                            .store(position.wrapping_add(1), Ordering::Release);
                        return Ok(());
                    }
                    Err(observed) => position = observed,
                }
            } else if difference < 0 {
                return Err(EnqueueError::Full(value));
            } else {
                position = self.enqueue.load(Ordering::Relaxed);
            }
        }
    }

    pub fn try_dequeue(&self) -> Result<T, DequeueError> {
        let mut position = self.dequeue.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[position % self.capacity];
            let sequence = slot.sequence.load(Ordering::Acquire);
            let difference = sequence.wrapping_sub(position.wrapping_add(1)) as isize;
            if difference == 0 {
                match self.dequeue.compare_exchange_weak(
                    position,
                    position.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        // The consumer owns this initialized slot until it resets the sequence.
                        let value = unsafe { (*slot.value.get()).assume_init_read() };
                        slot.sequence
                            .store(position.wrapping_add(self.capacity), Ordering::Release);
                        return Ok(value);
                    }
                    Err(observed) => position = observed,
                }
            } else if difference < 0 {
                return Err(DequeueError::Empty);
            } else {
                position = self.dequeue.load(Ordering::Relaxed);
            }
        }
    }
}

impl<T> Drop for ArrayQueue<T> {
    fn drop(&mut self) {
        while self.try_dequeue().is_ok() {}
    }
}

pub struct MutexQueue<T>(Mutex<std::collections::VecDeque<T>>, usize);

impl<T> MutexQueue<T> {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "capacity must be positive");
        Self(
            Mutex::new(std::collections::VecDeque::with_capacity(capacity)),
            capacity,
        )
    }

    pub fn try_enqueue(&self, value: T) -> Result<(), EnqueueError<T>> {
        let mut queue = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if queue.len() == self.1 {
            Err(EnqueueError::Full(value))
        } else {
            queue.push_back(value);
            Ok(())
        }
    }

    pub fn try_dequeue(&self) -> Result<T, DequeueError> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
            .ok_or(DequeueError::Empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn full_empty_and_fifo_semantics_match_reference() {
        let fast = ArrayQueue::new(2);
        let reference = MutexQueue::new(2);
        for queue in [&fast as &dyn Queue, &reference as &dyn Queue] {
            assert_eq!(queue.pop(), Err(DequeueError::Empty));
            assert_eq!(queue.push(1), Ok(()));
            assert_eq!(queue.push(2), Ok(()));
            assert_eq!(queue.push(3), Err(3));
            assert_eq!(queue.pop(), Ok(1));
            assert_eq!(queue.pop(), Ok(2));
            assert_eq!(queue.pop(), Err(DequeueError::Empty));
        }
    }

    trait Queue {
        fn push(&self, value: usize) -> Result<(), usize>;
        fn pop(&self) -> Result<usize, DequeueError>;
    }
    impl Queue for ArrayQueue<usize> {
        fn push(&self, v: usize) -> Result<(), usize> {
            self.try_enqueue(v).map_err(|e| match e {
                EnqueueError::Full(v) => v,
            })
        }
        fn pop(&self) -> Result<usize, DequeueError> {
            self.try_dequeue()
        }
    }
    impl Queue for MutexQueue<usize> {
        fn push(&self, v: usize) -> Result<(), usize> {
            self.try_enqueue(v).map_err(|e| match e {
                EnqueueError::Full(v) => v,
            })
        }
        fn pop(&self) -> Result<usize, DequeueError> {
            self.try_dequeue()
        }
    }

    #[test]
    fn concurrent_producers_and_consumers_preserve_every_value() {
        let queue = Arc::new(ArrayQueue::new(31));
        let mut threads = Vec::new();
        for producer in 0..4 {
            let queue = Arc::clone(&queue);
            threads.push(thread::spawn(move || {
                for item in 0..2_000 {
                    let value = producer * 2_000 + item;
                    let mut value = value;
                    loop {
                        match queue.try_enqueue(value) {
                            Ok(()) => break,
                            Err(EnqueueError::Full(returned)) => {
                                value = returned;
                                thread::yield_now();
                            }
                        }
                    }
                }
            }));
        }
        let output = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..4 {
            let queue = Arc::clone(&queue);
            let output = Arc::clone(&output);
            threads.push(thread::spawn(move || loop {
                match queue.try_dequeue() {
                    Ok(value) => output.lock().unwrap().push(value),
                    Err(DequeueError::Empty) => {
                        if output.lock().unwrap().len() == 8_000 {
                            break;
                        }
                        thread::yield_now();
                    }
                }
            }));
        }
        for worker in threads {
            worker.join().unwrap();
        }
        let output = output.lock().unwrap();
        assert_eq!(output.len(), 8_000);
        assert_eq!(output.iter().copied().collect::<HashSet<_>>().len(), 8_000);
    }
}
