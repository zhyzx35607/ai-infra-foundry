use bounded_queue_lab::{BoundedQueue, MutexQueue, RingQueue};
use std::env;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Instant;

#[derive(Clone, Copy)]
struct Config {
    cap: usize,
    producers: usize,
    consumers: usize,
    ops: usize,
    seed: u64,
}
fn parse() -> Result<(String, Config), String> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "bench".into());
    let mut c = Config {
        cap: 64,
        producers: 2,
        consumers: 2,
        ops: 20_000,
        seed: 1,
    };
    while let Some(k) = args.next() {
        let v = args
            .next()
            .ok_or_else(|| format!("missing value for {k}"))?
            .parse::<u64>()
            .map_err(|_| format!("invalid value for {k}"))?;
        match k.as_str() {
            "--capacity" => c.cap = v as usize,
            "--producers" => c.producers = v as usize,
            "--consumers" => c.consumers = v as usize,
            "--ops" => c.ops = v as usize,
            "--seed" => c.seed = v,
            _ => return Err(format!("unknown argument {k}")),
        }
    }
    if c.cap == 0 || c.cap > isize::MAX as usize || c.producers > usize::MAX - c.consumers - 1 {
        return Err("capacity or worker count is out of range".into());
    }
    if c.producers == 0 || c.consumers == 0 || c.ops == 0 {
        return Err("producers, consumers, and ops must be positive".into());
    }
    Ok((command, c))
}
fn run<Q: BoundedQueue<(usize, usize)> + 'static>(name: &str, q: Q, c: Config, seed: u64) {
    let q = Arc::new(q);
    let start = Instant::now();
    let barrier = Arc::new(Barrier::new(c.producers + c.consumers + 1));
    let mut producers = Vec::new();
    for p in 0..c.producers {
        let q = Arc::clone(&q);
        let count = (c.ops / c.producers) + usize::from(p < c.ops % c.producers);
        let ticket_offset = (seed as usize).wrapping_add(p.wrapping_mul(31)) % count.max(1);
        let gate = Arc::clone(&barrier);
        producers.push(thread::spawn(move || {
            gate.wait();
            for n in 0..count {
                let value = (p, n.wrapping_add(ticket_offset) % count);
                loop {
                    match q.try_push(value) {
                        Ok(()) => break,
                        Err(bounded_queue_lab::PushError::Full(_)) => thread::yield_now(),
                        Err(bounded_queue_lab::PushError::Closed(_)) => return,
                    }
                }
            }
        }));
    }
    let mut latencies = Vec::new();
    let mut consumers = Vec::new();
    for _ in 0..c.consumers {
        let q = Arc::clone(&q);
        let gate = Arc::clone(&barrier);
        consumers.push(thread::spawn(move || {
            gate.wait();
            let mut got = Vec::new();
            loop {
                let before = Instant::now();
                match q.try_pop() {
                    Some(v) => {
                        got.push((v, before.elapsed().as_nanos()));
                    }
                    None => {
                        if q.is_closed() {
                            break;
                        }
                        thread::yield_now();
                    }
                }
            }
            got
        }));
    }
    barrier.wait();
    // Producers are joined before close so every accepted item remains drainable.
    for h in producers {
        h.join().expect("producer panicked");
    }
    q.close();
    for h in consumers {
        let mut got = h.join().expect("consumer panicked");
        latencies.extend(got.drain(..).map(|(_, l)| l));
    }
    let elapsed = start.elapsed();
    println!("benchmark={name} capacity={} producers={} consumers={} requested_ops={} seed={} completed_ops={} elapsed_ms={} throughput_ops_s={:.0} latency_p50_ns={} latency_p95_ns={} latency_p99_ns={}", c.cap,c.producers,c.consumers,c.ops,c.seed,latencies.len(),elapsed.as_millis(),latencies.len() as f64/elapsed.as_secs_f64(),percentile(&mut latencies.clone(),50),percentile(&mut latencies.clone(),95),percentile(&mut latencies,99));
}
fn percentile(v: &mut [u128], p: usize) -> u128 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[((v.len() - 1) * p) / 100]
}
fn stress(c: Config) {
    let q = Arc::new(RingQueue::new(c.cap).expect("valid capacity"));
    let mut producers = Vec::new();
    let barrier = Arc::new(Barrier::new(c.producers + c.consumers + 1));
    for p in 0..c.producers {
        let q = Arc::clone(&q);
        let count = (c.ops / c.producers) + usize::from(p < c.ops % c.producers);
        let ticket_offset = (c.seed as usize).wrapping_add(p.wrapping_mul(31)) % count.max(1);
        let gate = Arc::clone(&barrier);
        producers.push(thread::spawn(move || {
            gate.wait();
            for n in 0..count {
                loop {
                    match q.try_push((p, n.wrapping_add(ticket_offset) % count)) {
                        Ok(()) => break,
                        Err(bounded_queue_lab::PushError::Full(_)) => thread::yield_now(),
                        Err(_) => panic!("unexpected close"),
                    }
                }
            }
        }));
    }
    let total = c.ops;
    let mut consumers = Vec::new();
    for _ in 0..c.consumers {
        let q = Arc::clone(&q);
        let gate = Arc::clone(&barrier);
        consumers.push(thread::spawn(move || {
            gate.wait();
            let mut got = Vec::new();
            loop {
                if let Some(v) = q.try_pop() {
                    got.push(v);
                } else if q.is_closed() {
                    break;
                } else {
                    thread::yield_now();
                }
            }
            got
        }));
    }
    barrier.wait();
    for p in producers {
        p.join().unwrap();
    }
    q.close();
    let all = consumers
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect::<Vec<_>>();
    let mut seen = (0..c.producers)
        .map(|p| vec![false; c.ops / c.producers + usize::from(p < c.ops % c.producers)])
        .collect::<Vec<_>>();
    for (p, n) in &all {
        assert!(
            *p < c.producers && *n < seen[*p].len(),
            "out-of-range payload"
        );
        assert!(!seen[*p][*n], "duplicate payload");
        seen[*p][*n] = true;
    }
    assert_eq!(all.len(), total, "lost items");
    assert!(seen.iter().flatten().all(|x| *x), "missing item");
    // Values are unique tickets. Per-producer FIFO is only promised when a producer is
    // sequentially publishing; simultaneous reservation does not define publication order.
    println!(
        "stress=passed capacity={} producers={} consumers={} operations={} seed={}",
        c.cap, c.producers, c.consumers, total, c.seed
    );
}
fn main() {
    match parse() {
        Err(e) => {
            eprintln!("{e}\nusage: queue-lab [stress|bench] [--capacity N --producers N --consumers N --ops N --seed N]");
            std::process::exit(2);
        }
        Ok((cmd, c)) => {
            if cmd == "stress" {
                stress(c);
            } else if cmd == "bench" {
                run(
                    "mutex",
                    MutexQueue::new(c.cap).expect("capacity"),
                    c,
                    c.seed,
                );
                run("ring", RingQueue::new(c.cap).expect("capacity"), c, c.seed);
            } else {
                eprintln!("unknown command {cmd}");
                std::process::exit(2);
            }
        }
    }
}
