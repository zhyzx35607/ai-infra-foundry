use lockfree_queue_lab::{ArrayQueue, DequeueError, EnqueueError, MutexQueue};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
enum Implementation {
    Ring,
    Mutex,
}

#[derive(Serialize)]
struct WorkerStats {
    worker: usize,
    operations: u64,
    enqueues: u64,
    dequeues: u64,
    full: u64,
    empty: u64,
}

#[derive(Serialize)]
struct Report {
    implementation: &'static str,
    seed: u64,
    capacity: usize,
    producers: usize,
    consumers: usize,
    elapsed_ns: u128,
    operations: u64,
    throughput_ops_per_sec: f64,
    latency_ns_p50: u64,
    latency_ns_p95: u64,
    latency_ns_p99: u64,
    full: u64,
    empty: u64,
    accepted: u64,
    consumed: u64,
    lost_or_duplicated: usize,
    workers: Vec<WorkerStats>,
}

struct Config {
    capacity: usize,
    producers: usize,
    consumers: usize,
    operations: u64,
    duration: Option<Duration>,
    seed: u64,
    deterministic: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = parse_args()?;
    let ring = run(&config, Implementation::Ring);
    let mutex = run(&config, Implementation::Mutex);
    println!("{}", serde_json::to_string(&vec![ring, mutex])?);
    Ok(())
}

fn parse_args() -> Result<Config, Box<dyn std::error::Error>> {
    let mut config = Config {
        capacity: 1024,
        producers: 2,
        consumers: 2,
        operations: 100_000,
        duration: None,
        seed: 1,
        deterministic: true,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?;
        match arg.as_str() {
            "--capacity" => config.capacity = value.parse()?,
            "--producers" => config.producers = value.parse()?,
            "--consumers" => config.consumers = value.parse()?,
            "--operations" => {
                config.operations = value.parse()?;
                config.duration = None;
            }
            "--duration-ms" => {
                config.duration = Some(Duration::from_millis(value.parse()?));
            }
            "--seed" => config.seed = value.parse()?,
            "--mode" => {
                config.deterministic = match value.as_str() {
                    "deterministic" => true,
                    "stress" => false,
                    _ => return Err("mode must be deterministic or stress".into()),
                }
            }
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    if config.capacity == 0
        || config.producers == 0
        || config.consumers == 0
        || config.operations == 0
    {
        return Err("capacity, worker counts, and operations must be positive".into());
    }
    Ok(config)
}

fn run(config: &Config, implementation: Implementation) -> Report {
    let ring = Arc::new(ArrayQueue::new(config.capacity));
    let mutex = Arc::new(MutexQueue::new(config.capacity));
    let produced = Arc::new(AtomicUsize::new(0));
    let consumed = Arc::new(AtomicUsize::new(0));
    let accepted_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let consumed_ids = Arc::new(std::sync::Mutex::new(Vec::new()));
    let enqueue_latencies = Arc::new(std::sync::Mutex::new(Vec::new()));
    let dequeue_latencies = Arc::new(std::sync::Mutex::new(Vec::new()));
    let completed_producers = Arc::new(AtomicUsize::new(0));
    let start = Instant::now();
    let deadline = config.duration.map(|duration| start + duration);
    let mut handles = Vec::new();

    for worker in 0..config.producers {
        let ring = Arc::clone(&ring);
        let mutex = Arc::clone(&mutex);
        let produced = Arc::clone(&produced);
        let accepted_ids = Arc::clone(&accepted_ids);
        let enqueue_latencies = Arc::clone(&enqueue_latencies);
        let completed_producers = Arc::clone(&completed_producers);
        let config_seed = config.seed;
        let operations = config.operations;
        let producer_count = config.producers;
        let deterministic = config.deterministic;
        handles.push(thread::spawn(move || {
            let mut stats = WorkerStats {
                worker,
                operations: 0,
                enqueues: 0,
                dequeues: 0,
                full: 0,
                empty: 0,
            };
            let mut rng = config_seed ^ ((worker as u64 + 1).wrapping_mul(0x9E3779B97F4A7C15));
            loop {
                if deadline.is_some_and(|end| Instant::now() >= end)
                    || (deadline.is_none()
                        && stats.enqueues
                            >= operations / producer_count as u64
                                + u64::from((worker as u64) < operations % producer_count as u64))
                {
                    break;
                }
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let id = ((worker as u64) << 48) | stats.enqueues;
                let value = if deterministic { id } else { id ^ rng };
                let attempt = Instant::now();
                let result = match implementation {
                    Implementation::Ring => ring.try_enqueue(value),
                    Implementation::Mutex => mutex.try_enqueue(value),
                };
                stats.operations += 1;
                match result {
                    Ok(()) => {
                        stats.enqueues += 1;
                        produced.fetch_add(1, Ordering::Relaxed);
                        accepted_ids.lock().unwrap().push(value);
                        enqueue_latencies
                            .lock()
                            .unwrap()
                            .push(attempt.elapsed().as_nanos().min(u64::MAX as u128) as u64);
                    }
                    Err(EnqueueError::Full(_)) => {
                        stats.full += 1;
                        thread::yield_now();
                    }
                }
            }
            completed_producers.fetch_add(1, Ordering::Release);
            stats
        }));
    }

    for index in 0..config.consumers {
        let ring = Arc::clone(&ring);
        let mutex = Arc::clone(&mutex);
        let produced = Arc::clone(&produced);
        let consumed = Arc::clone(&consumed);
        let consumed_ids = Arc::clone(&consumed_ids);
        let dequeue_latencies = Arc::clone(&dequeue_latencies);
        let completed_producers = Arc::clone(&completed_producers);
        let producer_count = config.producers;
        handles.push(thread::spawn(move || {
            let worker = producer_count + index;
            let mut stats = WorkerStats {
                worker,
                operations: 0,
                enqueues: 0,
                dequeues: 0,
                full: 0,
                empty: 0,
            };
            loop {
                if completed_producers.load(Ordering::Acquire) == producer_count
                    && consumed.load(Ordering::Relaxed) >= produced.load(Ordering::Relaxed)
                {
                    break;
                }
                let attempt = Instant::now();
                let result = match implementation {
                    Implementation::Ring => ring.try_dequeue(),
                    Implementation::Mutex => mutex.try_dequeue(),
                };
                stats.operations += 1;
                match result {
                    Ok(value) => {
                        stats.dequeues += 1;
                        consumed.fetch_add(1, Ordering::Relaxed);
                        consumed_ids.lock().unwrap().push(value);
                        dequeue_latencies
                            .lock()
                            .unwrap()
                            .push(attempt.elapsed().as_nanos().min(u64::MAX as u128) as u64);
                    }
                    Err(DequeueError::Empty) => {
                        stats.empty += 1;
                        thread::yield_now();
                    }
                }
            }
            stats
        }));
    }

    let workers = handles
        .into_iter()
        .map(|handle| handle.join().expect("worker thread panicked"))
        .collect::<Vec<_>>();
    let elapsed = start.elapsed();
    let accepted = accepted_ids.lock().unwrap();
    let removed = consumed_ids.lock().unwrap();
    let mut accepted_counts = HashMap::new();
    let mut consumed_counts = HashMap::new();
    for value in accepted.iter() {
        *accepted_counts.entry(value).or_insert(0usize) += 1;
    }
    for value in removed.iter() {
        *consumed_counts.entry(value).or_insert(0usize) += 1;
    }
    let discrepancy = accepted_counts
        .keys()
        .chain(consumed_counts.keys())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .map(|value| {
            accepted_counts
                .get(value)
                .copied()
                .unwrap_or(0)
                .abs_diff(consumed_counts.get(value).copied().unwrap_or(0))
        })
        .sum();
    let operation_count = workers.iter().map(|stats| stats.operations).sum::<u64>();
    let mut latencies = enqueue_latencies.lock().unwrap().clone();
    latencies.extend(dequeue_latencies.lock().unwrap().iter().copied());
    let total_full = workers.iter().map(|stats| stats.full).sum::<u64>();
    let total_empty = workers.iter().map(|stats| stats.empty).sum::<u64>();
    Report {
        implementation: match implementation {
            Implementation::Ring => "sequence_ring",
            Implementation::Mutex => "mutex",
        },
        seed: config.seed,
        capacity: config.capacity,
        producers: config.producers,
        consumers: config.consumers,
        elapsed_ns: elapsed.as_nanos(),
        operations: operation_count,
        throughput_ops_per_sec: operation_count as f64 / elapsed.as_secs_f64(),
        latency_ns_p50: percentile(&mut latencies.clone(), 50),
        latency_ns_p95: percentile(&mut latencies.clone(), 95),
        latency_ns_p99: percentile(&mut latencies, 99),
        full: total_full,
        empty: total_empty,
        accepted: accepted.len() as u64,
        consumed: removed.len() as u64,
        lost_or_duplicated: discrepancy,
        workers,
    }
}

fn percentile(values: &mut [u64], percentile: usize) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    values[((values.len() - 1) * percentile).div_ceil(100)]
}
