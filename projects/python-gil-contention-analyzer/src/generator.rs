//! Deterministic synthetic workloads for exercising the analyzer.
//!
//! The generator deliberately uses a small, fixed PRNG so its output is stable
//! across platforms and Rust versions. Each returned string is one schema-v1
//! JSONL record.

use serde_json::json;

/// Produce a contended workload with `threads` workers and `rounds` GIL turns
/// per worker. `seed` controls small scheduling perturbations, not validity.
#[must_use]
pub fn generate(seed: u64, threads: u32, rounds: u32) -> Vec<String> {
    let mut rng = seed;
    let mut out = Vec::with_capacity((threads as usize).saturating_mul(rounds as usize + 3));
    let mut now = 1_u64;
    for tid in 0..threads {
        out.push(record(now, tid, "thread_start"));
        now += 1;
        out.push(record(now, tid, "runnable"));
        now += 1;
    }

    // A single deterministic owner at a time models serialized Python bytecode;
    // every other worker remains runnable and periodically requests the GIL.
    let mut owner = 0_u32;
    for turn in 0..rounds.saturating_mul(threads) {
        if threads == 0 {
            break;
        }
        owner %= threads;
        for offset in 1..threads {
            let waiter = (owner + offset) % threads;
            out.push(record(now, waiter, "acquire"));
            now += 1;
        }
        out.push(record(now, owner, "acquire"));
        now += 1;
        // A seeded, bounded hold duration makes workload comparisons useful.
        rng = rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        now = now.saturating_add(4 + ((rng >> 32) % 7));
        out.push(record(now, owner, "release"));
        now += 1;
        owner = (owner + 1 + ((rng >> 40) as u32 % threads)) % threads;
        let scheduled = (owner + turn % threads) % threads;
        out.push(record(now, scheduled, "scheduled"));
        now += 1;
    }
    for tid in 0..threads {
        out.push(record(now, tid, "thread_end"));
        now += 1;
    }
    out
}

fn record(timestamp_ns: u64, thread_id: u32, event: &str) -> String {
    json!({
        "schema_version": 1,
        "timestamp_ns": timestamp_ns,
        "thread_id": thread_id,
        "event": event,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::generate;
    use serde_json::Value;

    #[test]
    fn seeded_trace_is_repeatable_and_versioned() {
        let first = generate(42, 3, 2);
        assert_eq!(first, generate(42, 3, 2));
        assert!(first.iter().all(|line| {
            let value: Value = serde_json::from_str(line).unwrap();
            value["schema_version"] == 1
                && value["timestamp_ns"].is_number()
                && value["thread_id"].is_number()
                && value["event"].is_string()
        }));
        assert_ne!(first, generate(43, 3, 2));
    }

    #[test]
    fn zero_threads_is_a_valid_empty_workload() {
        assert_eq!(generate(0, 0, 10), Vec::<String>::new());
    }
}
