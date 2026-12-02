use lease_object_pool::{AcquireError, ObjectPool};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[test]
fn returns_are_reused_and_shutdown_discards_outstanding_leases() {
    let pool = ObjectPool::new(1, || String::from("resource"));
    let first = pool.acquire().unwrap();
    drop(first);
    let mut reused = pool.acquire().unwrap();
    reused.push_str(" updated");
    drop(reused);
    assert_eq!(pool.metrics().reused, 1);
    pool.shutdown();
    assert_eq!(pool.metrics().discarded, 1);
    assert!(matches!(pool.acquire_timeout(Duration::ZERO), Err(AcquireError::Closed)));
}

#[test]
fn timeout_and_shutdown_wake_waiters_without_exceeding_capacity() {
    let created = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&created);
    let pool = ObjectPool::new(2, move || observed.fetch_add(1, Ordering::SeqCst) + 1);
    let mut workers = Vec::new();
    for _ in 0..8 {
        let pool = pool.clone();
        workers.push(thread::spawn(move || {
            for _ in 0..100 {
                let mut lease = pool.acquire().unwrap();
                *lease += 1;
                thread::yield_now();
            }
        }));
    }
    for worker in workers { worker.join().unwrap(); }
    assert!(created.load(Ordering::SeqCst) <= 2);
    let held = pool.acquire().unwrap();
    let held_second = pool.acquire().unwrap();
    assert!(matches!(pool.acquire_timeout(Duration::from_millis(2)), Err(AcquireError::Timeout)));
    pool.shutdown();
    drop(held);
    drop(held_second);
    assert_eq!(pool.metrics().active, 0);
    assert_eq!(pool.metrics().discarded, 2);
}

#[test]
fn shutdown_releases_idle_values_and_rejects_new_work() {
    let pool = ObjectPool::new(1, || 7usize);
    drop(pool.acquire().unwrap());
    pool.shutdown();
    let metrics = pool.metrics();
    assert_eq!(metrics.idle, 0);
    assert_eq!(metrics.discarded, 1);
    assert!(pool.acquire().is_err());
}
