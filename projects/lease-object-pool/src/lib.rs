use std::fmt;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Snapshot of pool activity. `active` counts checked-out leases and `waiting`
/// counts callers currently blocked acquiring an object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub active: usize,
    pub idle: usize,
    pub waiting: usize,
    pub created: u64,
    pub reused: u64,
    pub discarded: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcquireError {
    Timeout,
    Closed,
}

impl fmt::Display for AcquireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("timed out waiting for an object"),
            Self::Closed => f.write_str("object pool is shut down"),
        }
    }
}
impl std::error::Error for AcquireError {}

struct State<T> {
    idle: Vec<T>,
    active: usize,
    waiting: usize,
    created: u64,
    reused: u64,
    discarded: u64,
    closed: bool,
}

struct Inner<T> {
    capacity: usize,
    state: Mutex<State<T>>,
    changed: Condvar,
}

/// A bounded pool of objects. The factory runs while reserving a capacity slot,
/// so at most `capacity` objects can exist, including objects being created.
pub struct ObjectPool<T, F> {
    inner: Arc<Inner<T>>,
    factory: Arc<F>,
}

impl<T, F> Clone for ObjectPool<T, F> {
    fn clone(&self) -> Self {
        Self { inner: Arc::clone(&self.inner), factory: Arc::clone(&self.factory) }
    }
}

impl<T, F: Fn() -> T> ObjectPool<T, F> {
    pub fn new(capacity: usize, factory: F) -> Self {
        assert!(capacity > 0, "pool capacity must be positive");
        Self {
            inner: Arc::new(Inner {
                capacity,
                state: Mutex::new(State {
                    idle: Vec::new(), active: 0, waiting: 0,
                    created: 0, reused: 0, discarded: 0, closed: false,
                }),
                changed: Condvar::new(),
            }),
            factory: Arc::new(factory),
        }
    }

    /// Wait indefinitely for a lease. Returns `Closed` after shutdown.
    pub fn acquire(&self) -> Result<Lease<T>, AcquireError> {
        self.acquire_inner(None)
    }

    /// Wait up to `timeout` for a lease. A zero timeout still succeeds if an
    /// idle object or capacity slot is immediately available.
    pub fn acquire_timeout(&self, timeout: Duration) -> Result<Lease<T>, AcquireError> {
        self.acquire_inner(Some(Instant::now() + timeout))
    }

    fn acquire_inner(&self, deadline: Option<Instant>) -> Result<Lease<T>, AcquireError> {
        let mut state = lock(&self.inner.state);
        loop {
            if state.closed { return Err(AcquireError::Closed); }
            if let Some(value) = state.idle.pop() {
                state.active += 1;
                state.reused += 1;
                return Ok(Lease { value: Some(value), inner: Arc::clone(&self.inner) });
            }
            if state.active + state.idle.len() < self.inner.capacity {
                // Reserve the slot before invoking user code. Drop the lock so a
                // factory may be slow without blocking returns/shutdown.
                state.active += 1;
                state.created += 1;
                drop(state);
                let value = (self.factory)();
                return Ok(Lease { value: Some(value), inner: Arc::clone(&self.inner) });
            }
            state.waiting += 1;
            state = match deadline {
                None => self.inner.changed.wait(state).unwrap_or_else(|e| e.into_inner()),
                Some(end) => {
                    let now = Instant::now();
                    if now >= end {
                        state.waiting -= 1;
                        return Err(AcquireError::Timeout);
                    }
                    let (next, result) = self.inner.changed.wait_timeout(state, end - now)
                        .unwrap_or_else(|e| e.into_inner());
                    state = next;
                    if result.timed_out() && state.active + state.idle.len() >= self.inner.capacity {
                        state.waiting -= 1;
                        return if state.closed { Err(AcquireError::Closed) } else { Err(AcquireError::Timeout) };
                    }
                    state
                }
            };
            state.waiting -= 1;
        }
    }

    /// Close the pool. Existing leases remain valid; their values are dropped
    /// when returned. All waiters wake and future acquisitions return `Closed`.
    pub fn shutdown(&self) {
        let mut state = lock(&self.inner.state);
        if !state.closed {
            state.closed = true;
            state.discarded += state.idle.len() as u64;
            state.idle.clear();
            self.inner.changed.notify_all();
        }
    }

    pub fn is_closed(&self) -> bool { lock(&self.inner.state).closed }

    pub fn metrics(&self) -> Metrics {
        let state = lock(&self.inner.state);
        Metrics {
            active: state.active,
            idle: state.idle.len(),
            waiting: state.waiting,
            created: state.created,
            reused: state.reused,
            discarded: state.discarded,
        }
    }
}

/// Exclusive ownership of a checked-out object. Dropping the lease returns it
/// to the pool, unless the pool has shut down, in which case it is discarded.
pub struct Lease<T> {
    value: Option<T>,
    inner: Arc<Inner<T>>,
}
impl<T> Deref for Lease<T> {
    type Target = T;
    fn deref(&self) -> &T { self.value.as_ref().expect("lease value is present") }
}
impl<T> DerefMut for Lease<T> {
    fn deref_mut(&mut self) -> &mut T { self.value.as_mut().expect("lease value is present") }
}
impl<T> Drop for Lease<T> {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            let mut state = lock(&self.inner.state);
            state.active -= 1;
            if state.closed {
                state.discarded += 1;
                drop(value);
            } else {
                state.idle.push(value);
            }
            self.inner.changed.notify_one();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
