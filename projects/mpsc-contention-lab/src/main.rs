use mpsc_contention_lab::{BoundedMpsc, Queue, SeededWorkload, Strategy, Timed};
use std::env;
use std::error::Error;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
enum Pattern {
    Steady,
    Burst,
}

impl Pattern {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "steady" => Ok(Self::Steady),
            "burst" => Ok(Self::Burst),
            _ => Err(format!("unknown pattern {value}")),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Steady => "steady",
            Self::Burst => "burst",
        }
    }
}

struct Config {
    capacity: usize,
    producers: usize,
    operations: usize,
    payload_size: usize,
    burst_size: usize,
    consumer_pause_us: u64,
    seed: u64,
    pattern: Pattern,
    strategy: Strategy,
    block_on_full: bool,
}

struct Report {
    schema_version: u32,
    strategy: &'static str,
    seed: u64,
    capacity: usize,
    producers: usize,
    operations_requested: usize,
    payload_size_bytes: usize,
    pattern: &'static str,
    burst_size: usize,
    consumer_pause_us: u64,
    backpressure: &'static str,
    elapsed_ns: u128,
    throughput_ops_per_second: f64,
    accepted: usize,
    consumed: usize,
    dropped_full: usize,
    blocked_retries: usize,
    peak_occupancy: usize,
    average_sampled_occupancy: f64,
    occupancy_samples: usize,
    latency_histogram: Vec<HistogramBucket>,
    producer_fairness: Vec<ProducerReport>,
}

struct HistogramBucket {
    upper_bound_ns: Option<u64>,
    count: usize,
}

struct ProducerReport {
    producer_id: usize,
    requested: usize,
    accepted: usize,
    dropped_full: usize,
    blocked_retries: usize,
    acceptance_ratio: f64,
}

struct ProducerCounts {
    accepted: AtomicUsize,
    dropped: AtomicUsize,
    retries: AtomicUsize,
}

fn parse_args() -> Result<Config, String> {
    let mut config = Config {
        capacity: 64,
        producers: 4,
        operations: 20_000,
        payload_size: 8,
        burst_size: 16,
        consumer_pause_us: 0,
        seed: 1,
        pattern: Pattern::Steady,
        strategy: Strategy::Mutex,
        block_on_full: false,
    };
    let mut args = env::args().skip(1);
    while let Some(key) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {key}"))?;
        match key.as_str() {
            "--capacity" => config.capacity = parse_num(&key, &value)?,
            "--producers" => config.producers = parse_num(&key, &value)?,
            "--ops" => config.operations = parse_num(&key, &value)?,
            "--payload-size" => config.payload_size = parse_num(&key, &value)?,
            "--burst-size" => config.burst_size = parse_num(&key, &value)?,
            "--consumer-pause-us" => config.consumer_pause_us = parse_num(&key, &value)?,
            "--seed" => config.seed = parse_num(&key, &value)?,
            "--pattern" => config.pattern = Pattern::parse(&value)?,
            "--strategy" => {
                config.strategy = match value.as_str() {
                    "mutex" => Strategy::Mutex,
                    "spin" => Strategy::Spin,
                    _ => return Err(format!("unknown strategy {value}")),
                }
            }
            "--backpressure" => {
                config.block_on_full = match value.as_str() {
                    "drop" => false,
                    "block" => true,
                    _ => return Err(format!("unknown backpressure mode {value}")),
                }
            }
            _ => return Err(format!("unknown argument {key}")),
        }
    }
    if config.capacity == 0 || config.producers == 0 || config.operations == 0 {
        return Err("capacity, producers, and ops must be positive".into());
    }
    if config.producers > 1024 || config.capacity > isize::MAX as usize / 2 {
        return Err("worker count or capacity is out of range".into());
    }
    if matches!(config.pattern, Pattern::Burst) && config.burst_size == 0 {
        return Err("burst-size must be positive".into());
    }
    Ok(config)
}

fn parse_num<T: std::str::FromStr>(key: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("invalid value for {key}"))
}

fn run(config: Config) -> Result<Report, Box<dyn Error>> {
    let queue = Arc::new(Queue::<Timed<Vec<u8>>>::new(
        config.capacity,
        config.strategy,
    )?);
    let running = Arc::new(AtomicBool::new(true));
    let start_gate = Arc::new(Barrier::new(config.producers + 2));
    let peak = Arc::new(AtomicUsize::new(0));
    let occupancy_total = Arc::new(AtomicUsize::new(0));
    let occupancy_samples = Arc::new(AtomicUsize::new(0));
    let latency = Arc::new(Mutex::new([0usize; 16]));
    let counts = (0..config.producers)
        .map(|_| {
            Arc::new(ProducerCounts {
                accepted: AtomicUsize::new(0),
                dropped: AtomicUsize::new(0),
                retries: AtomicUsize::new(0),
            })
        })
        .collect::<Vec<_>>();
    let requested = (0..config.producers)
        .map(|producer| {
            config.operations / config.producers
                + usize::from(producer < config.operations % config.producers)
        })
        .collect::<Vec<_>>();
    let run_start = Instant::now();
    let consumer = {
        let queue = Arc::clone(&queue);
        let running = Arc::clone(&running);
        let gate = Arc::clone(&start_gate);
        let peak = Arc::clone(&peak);
        let occupancy_total = Arc::clone(&occupancy_total);
        let occupancy_samples = Arc::clone(&occupancy_samples);
        let latency = Arc::clone(&latency);
        let pause = Duration::from_micros(config.consumer_pause_us);
        thread::spawn(move || {
            gate.wait();
            let mut consumed = 0usize;
            while running.load(Ordering::Acquire) || queue.len() > 0 {
                if let Some(item) = queue.try_pop() {
                    std::hint::black_box(item.value);
                    let elapsed =
                        item.enqueued_at.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                    let bucket = histogram_bucket(elapsed);
                    latency
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)[bucket] += 1;
                    consumed += 1;
                    if !pause.is_zero() {
                        thread::sleep(pause);
                    }
                } else {
                    thread::yield_now();
                }
                peak.fetch_max(queue.len(), Ordering::Relaxed);
                let occupancy = queue.len();
                occupancy_total.fetch_add(occupancy, Ordering::Relaxed);
                occupancy_samples.fetch_add(1, Ordering::Relaxed);
            }
            consumed
        })
    };
    let mut workers = Vec::with_capacity(config.producers);
    for (producer, &count) in requested.iter().enumerate() {
        let queue = Arc::clone(&queue);
        let gate = Arc::clone(&start_gate);
        let counts = Arc::clone(&counts[producer]);
        let seed = config.seed ^ (producer as u64).wrapping_mul(0xD6E8FEB86659FD93);
        let payload_size = config.payload_size;
        let pattern = config.pattern;
        let burst_size = config.burst_size;
        let block_on_full = config.block_on_full;
        let peak = Arc::clone(&peak);
        let occupancy_total = Arc::clone(&occupancy_total);
        let occupancy_samples = Arc::clone(&occupancy_samples);
        let worker = thread::spawn(move || {
            let mut rng = SeededWorkload::new(seed);
            gate.wait();
            for operation in 0..count {
                if matches!(pattern, Pattern::Burst) && operation > 0 && operation % burst_size == 0
                {
                    thread::yield_now();
                }
                let mut payload = Timed {
                    enqueued_at: Instant::now(),
                    value: rng.payload(payload_size),
                };
                loop {
                    match queue.try_push(payload) {
                        Ok(()) => {
                            counts.accepted.fetch_add(1, Ordering::Relaxed);
                            peak.fetch_max(queue.len(), Ordering::Relaxed);
                            let occupancy = queue.len();
                            occupancy_total.fetch_add(occupancy, Ordering::Relaxed);
                            occupancy_samples.fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                        Err(mpsc_contention_lab::PushError::Full(value)) if block_on_full => {
                            payload = value;
                            counts.retries.fetch_add(1, Ordering::Relaxed);
                            thread::yield_now();
                        }
                        Err(mpsc_contention_lab::PushError::Full(_)) => {
                            counts.dropped.fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            }
        });
        workers.push(worker);
    }
    start_gate.wait();
    for worker in workers {
        worker.join().map_err(|_| "producer thread panicked")?;
    }
    running.store(false, Ordering::Release);
    let consumed = consumer.join().map_err(|_| "consumer thread panicked")?;
    let elapsed = run_start.elapsed();
    let producer_fairness = counts
        .iter()
        .enumerate()
        .map(|(producer_id, count)| ProducerReport {
            producer_id,
            requested: requested[producer_id],
            accepted: count.accepted.load(Ordering::Relaxed),
            dropped_full: count.dropped.load(Ordering::Relaxed),
            blocked_retries: count.retries.load(Ordering::Relaxed),
            acceptance_ratio: if requested[producer_id] == 0 {
                0.0
            } else {
                count.accepted.load(Ordering::Relaxed) as f64 / requested[producer_id] as f64
            },
        })
        .collect::<Vec<_>>();
    let accepted = producer_fairness.iter().map(|entry| entry.accepted).sum();
    let dropped_full = producer_fairness
        .iter()
        .map(|entry| entry.dropped_full)
        .sum();
    let blocked_retries = producer_fairness
        .iter()
        .map(|entry| entry.blocked_retries)
        .sum();
    let mut histogram = latency
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let bounds = [
        50,
        100,
        200,
        500,
        1_000,
        2_000,
        5_000,
        10_000,
        20_000,
        50_000,
        100_000,
        500_000,
        1_000_000,
        10_000_000,
        100_000_000,
    ];
    let latency_histogram = histogram
        .iter_mut()
        .enumerate()
        .map(|(index, count)| HistogramBucket {
            upper_bound_ns: bounds.get(index).copied(),
            count: std::mem::take(count),
        })
        .collect();
    if accepted != consumed || accepted + dropped_full != config.operations {
        return Err("accounting invariant failed".into());
    }
    let peak_occupancy = peak.load(Ordering::Relaxed);
    let occupancy_samples = occupancy_samples.load(Ordering::Relaxed);
    let average_sampled_occupancy = if occupancy_samples == 0 {
        0.0
    } else {
        occupancy_total.load(Ordering::Relaxed) as f64 / occupancy_samples as f64
    };
    if peak_occupancy > config.capacity {
        return Err("capacity invariant failed".into());
    }
    Ok(Report {
        schema_version: 1,
        strategy: config.strategy.name(),
        seed: config.seed,
        capacity: config.capacity,
        producers: config.producers,
        operations_requested: config.operations,
        payload_size_bytes: config.payload_size,
        pattern: config.pattern.name(),
        burst_size: config.burst_size,
        consumer_pause_us: config.consumer_pause_us,
        backpressure: if config.block_on_full {
            "block"
        } else {
            "drop"
        },
        elapsed_ns: elapsed.as_nanos(),
        throughput_ops_per_second: accepted as f64 / elapsed.as_secs_f64(),
        accepted,
        consumed,
        dropped_full,
        blocked_retries,
        peak_occupancy,
        average_sampled_occupancy,
        occupancy_samples,
        latency_histogram,
        producer_fairness,
    })
}

fn histogram_bucket(ns: u64) -> usize {
    const BOUNDS: [u64; 15] = [
        50,
        100,
        200,
        500,
        1_000,
        2_000,
        5_000,
        10_000,
        20_000,
        50_000,
        100_000,
        500_000,
        1_000_000,
        10_000_000,
        100_000_000,
    ];
    BOUNDS.iter().position(|bound| ns <= *bound).unwrap_or(15)
}

impl Report {
    fn to_json(&self) -> String {
        let histogram = self
            .latency_histogram
            .iter()
            .map(|bucket| {
                format!(
                    "{{\"upper_bound_ns\":{},\"count\":{}}}",
                    bucket
                        .upper_bound_ns
                        .map_or("null".to_string(), |value| value.to_string()),
                    bucket.count
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let producers = self.producer_fairness.iter().map(|producer| {
            format!("{{\"producer_id\":{},\"requested\":{},\"accepted\":{},\"acceptance_ratio\":{},\"dropped_full\":{},\"blocked_retries\":{}}}", producer.producer_id, producer.requested, producer.accepted, producer.acceptance_ratio, producer.dropped_full, producer.blocked_retries)
        }).collect::<Vec<_>>().join(",");
        format!("{{\"schema_version\":{},\"strategy\":\"{}\",\"seed\":{},\"capacity\":{},\"producers\":{},\"operations_requested\":{},\"payload_size_bytes\":{},\"pattern\":\"{}\",\"burst_size\":{},\"consumer_pause_us\":{},\"backpressure\":\"{}\",\"elapsed_ns\":{},\"throughput_ops_per_second\":{},\"accepted\":{},\"consumed\":{},\"dropped_full\":{},\"blocked_retries\":{},\"peak_occupancy\":{},\"average_sampled_occupancy\":{},\"occupancy_samples\":{},\"latency_histogram\":[{}],\"producer_fairness\":[{}]}}", self.schema_version, self.strategy, self.seed, self.capacity, self.producers, self.operations_requested, self.payload_size_bytes, self.pattern, self.burst_size, self.consumer_pause_us, self.backpressure, self.elapsed_ns, self.throughput_ops_per_second, self.accepted, self.consumed, self.dropped_full, self.blocked_retries, self.peak_occupancy, self.average_sampled_occupancy, self.occupancy_samples, histogram, producers)
    }
}

fn main() {
    match parse_args().and_then(|config| run(config).map_err(|error| error.to_string())) {
        Ok(report) => println!("{}", report.to_json()),
        Err(error) => {
            eprintln!("{error}\nusage: mpsc-contention-lab [--capacity N --producers N --ops N --payload-size N --pattern steady|burst --burst-size N --consumer-pause-us N --backpressure drop|block --strategy mutex|spin --seed N]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_exposes_occupancy_and_zero_work_producer_fairness() {
        let report = run(Config {
            capacity: 2,
            producers: 2,
            operations: 1,
            payload_size: 0,
            burst_size: 1,
            consumer_pause_us: 0,
            seed: 7,
            pattern: Pattern::Steady,
            strategy: Strategy::Mutex,
            block_on_full: false,
        })
        .unwrap();

        assert_eq!(report.accepted, 1);
        assert_eq!(report.producer_fairness[1].acceptance_ratio, 0.0);
        assert!(report.occupancy_samples > 0);
        let json = report.to_json();
        assert!(json.contains("\"average_sampled_occupancy\":"));
        assert!(json.contains("\"acceptance_ratio\":"));
        assert!(json.contains("\"dropped_full\":"));
        assert!(json.contains("\"blocked_retries\":"));
    }
}
