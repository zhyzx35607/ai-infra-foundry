use token_stream_mux::{Config, Event, Policy, Scheduler};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seed = args.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(7);
    let count = args
        .get(2)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1000);
    for policy in [Policy::Fifo, Policy::Weighted] {
        let mut scheduler = Scheduler::new(
            Config {
                per_stream_capacity: count.max(1),
                global_capacity: count.max(1) * 4,
                quantum: 1,
                starvation_after: 100,
            },
            policy,
        );
        for i in 0..4 {
            scheduler.add_stream(format!("s{i}"), i + 1);
        }
        let mut rng = seed;
        let mut sequences = [0u64; 4];
        for _ in 0..count {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let i = (rng >> 32) % 4;
            let sequence = sequences[i as usize];
            sequences[i as usize] += 1;
            let event = Event {
                stream: format!("s{i}"),
                sequence,
                payload: vec![0],
                deadline: None,
                terminal: false,
            };
            let _ = scheduler.enqueue(event);
        }
        let mut latency = Vec::new();
        let mut served = [0usize; 4];
        let mut last_sequence = [None; 4];
        let mut ordered = true;
        while scheduler.queued() > 0 {
            let before = scheduler.queued();
            if let Some(event) = scheduler.next(0) {
                let i = event.stream[1..].parse::<usize>().unwrap();
                ordered &= last_sequence[i].is_none_or(|last| event.sequence == last + 1);
                last_sequence[i] = Some(event.sequence);
                served[i] += 1;
                latency.push((count - before) as u64);
            }
        }
        latency.sort_unstable();
        let percentile = |p: f64| latency[(latency.len().saturating_sub(1) as f64 * p) as usize];
        let sum: usize = served.iter().sum();
        let squares: usize = served.iter().map(|n| n * n).sum();
        let fairness = if squares == 0 {
            1.0
        } else {
            (sum * sum) as f64 / (4 * squares) as f64
        };
        println!("policy={policy:?} seed={seed} events={} p50_ticks={} p95_ticks={} p99_ticks={} high_water={} dropped={} cancelled={} fairness={fairness:.4} ordered={ordered}",
            latency.len(), percentile(0.50), percentile(0.95), percentile(0.99), scheduler.high_water(), scheduler.dropped(), scheduler.cancelled());
    }
}
