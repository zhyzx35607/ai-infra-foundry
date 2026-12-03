//! Deterministic synthetic JSONL traces used for repeatable analyzer checks.

use std::{
    io::{self, Write},
    str::FromStr,
};

/// Upper bound accepted by the CLI to keep synthetic runs finite and reviewable.
pub const MAX_GENERATED_ALLOCATIONS: usize = 1_000_000;

/// Workload shape emitted by [`generate_jsonl`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    /// Bursty allocations that are freed soon after each batch is created.
    Churn,
    /// Allocations remain live for the bulk of the trace before being freed.
    Retained,
    /// Each batch mixes short-lived temporary buffers with a longer-lived cache item.
    Mixed,
    /// The final quarter of allocations has no matching free event.
    Incomplete,
}

impl FromStr for Profile {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "churn" => Ok(Self::Churn),
            "retained" => Ok(Self::Retained),
            "mixed" => Ok(Self::Mixed),
            "incomplete" => Ok(Self::Incomplete),
            _ => Err(format!(
                "unknown profile {value:?}; expected churn, retained, mixed, or incomplete"
            )),
        }
    }
}

#[derive(Clone, Debug)]
struct Allocation {
    id: usize,
    size: u64,
    tag: &'static str,
}

/// Produce a seeded trace with monotonically increasing event sequence and time.
///
/// Every profile emits exactly `allocations` alloc events. All except `Incomplete`
/// also emit one matching free per allocation. The incomplete profile frees the
/// oldest three quarters, leaving a deterministic suffix live at end of input.
/// The output format is one compact JSON object per line.
pub fn generate_jsonl(profile: Profile, seed: u64, allocations: usize) -> String {
    let mut output = Vec::new();
    write_jsonl(&mut output, profile, seed, allocations)
        .expect("writing generated records to a Vec cannot fail");
    String::from_utf8(output).expect("generated JSONL is valid UTF-8")
}

/// Stream a synthetic trace to a writer. Retained profiles keep their allocation
/// descriptors until matching frees are emitted, while the JSON output itself is
/// never accumulated in memory.
pub fn write_jsonl<W: Write>(
    output: &mut W,
    profile: Profile,
    seed: u64,
    allocations: usize,
) -> io::Result<()> {
    let mut rng = SmallRng::new(seed);
    let mut sequence = 0u64;
    let mut time_ns = 0u64;

    match profile {
        Profile::Churn => {
            let mut first = 0usize;
            while first < allocations {
                let end = first.saturating_add(16).min(allocations);
                let batch: Vec<_> = (first..end)
                    .map(|id| make_allocation(id, profile, &mut rng))
                    .collect();
                for allocation in &batch {
                    time_ns = time_ns.saturating_add(100 + rng.below(900));
                    emit_alloc(output, allocation, sequence, time_ns)?;
                    sequence = sequence.saturating_add(1);
                }
                time_ns = time_ns.saturating_add(2_000 + rng.below(8_000));
                for allocation in &batch {
                    time_ns = time_ns.saturating_add(50 + rng.below(250));
                    emit_free(output, allocation.id, sequence, time_ns)?;
                    sequence = sequence.saturating_add(1);
                }
                first = end;
            }
        }
        Profile::Retained => {
            let mut live = Vec::with_capacity(allocations);
            for id in 0..allocations {
                let allocation = make_allocation(id, profile, &mut rng);
                time_ns = time_ns.saturating_add(500 + rng.below(2_500));
                emit_alloc(output, &allocation, sequence, time_ns)?;
                sequence = sequence.saturating_add(1);
                live.push(allocation);
            }
            time_ns = time_ns.saturating_add(100_000_000);
            for allocation in live.iter().rev() {
                time_ns = time_ns.saturating_add(500 + rng.below(1_500));
                emit_free(output, allocation.id, sequence, time_ns)?;
                sequence = sequence.saturating_add(1);
            }
        }
        Profile::Mixed => {
            let mut retained = Vec::new();
            let mut first = 0usize;
            while first < allocations {
                let end = first.saturating_add(8).min(allocations);
                let mut temporary = Vec::new();
                for id in first..end {
                    let allocation = make_allocation(id, profile, &mut rng);
                    time_ns = time_ns.saturating_add(250 + rng.below(1_000));
                    emit_alloc(output, &allocation, sequence, time_ns)?;
                    sequence = sequence.saturating_add(1);
                    if id.is_multiple_of(4) {
                        retained.push(allocation);
                    } else {
                        temporary.push(allocation);
                    }
                }
                time_ns = time_ns.saturating_add(3_000 + rng.below(5_000));
                for allocation in &temporary {
                    time_ns = time_ns.saturating_add(100 + rng.below(300));
                    emit_free(output, allocation.id, sequence, time_ns)?;
                    sequence = sequence.saturating_add(1);
                }
                first = end;
            }
            time_ns = time_ns.saturating_add(25_000_000);
            for allocation in retained.iter().rev() {
                time_ns = time_ns.saturating_add(500 + rng.below(1_500));
                emit_free(output, allocation.id, sequence, time_ns)?;
                sequence = sequence.saturating_add(1);
            }
        }
        Profile::Incomplete => {
            let mut live = Vec::with_capacity(allocations);
            for id in 0..allocations {
                let allocation = make_allocation(id, profile, &mut rng);
                time_ns = time_ns.saturating_add(300 + rng.below(1_700));
                emit_alloc(output, &allocation, sequence, time_ns)?;
                sequence = sequence.saturating_add(1);
                live.push(allocation);
            }
            time_ns = time_ns.saturating_add(5_000_000);
            let completed = allocations.saturating_mul(3) / 4;
            for allocation in &live[..completed] {
                time_ns = time_ns.saturating_add(100 + rng.below(500));
                emit_free(output, allocation.id, sequence, time_ns)?;
                sequence = sequence.saturating_add(1);
            }
        }
    }

    Ok(())
}

fn make_allocation(id: usize, profile: Profile, rng: &mut SmallRng) -> Allocation {
    const SIZES: [u64; 9] = [16, 32, 64, 128, 256, 512, 1_024, 4_096, 16_384];
    let tag = match profile {
        Profile::Churn => ["request_scratch", "decode_buffer", "token_temp"][rng.below(3) as usize],
        Profile::Retained => ["model_cache", "index_cache", "workspace"][rng.below(3) as usize],
        Profile::Mixed => {
            if id.is_multiple_of(4) {
                ["model_cache", "index_cache"][rng.below(2) as usize]
            } else {
                ["request_scratch", "decode_buffer", "token_temp"][rng.below(3) as usize]
            }
        }
        Profile::Incomplete => ["stream_buffer", "pending_batch"][rng.below(2) as usize],
    };
    Allocation {
        id,
        size: SIZES[rng.below(SIZES.len() as u64) as usize],
        tag,
    }
}

fn emit_alloc<W: Write>(
    output: &mut W,
    allocation: &Allocation,
    sequence: u64,
    time_ns: u64,
) -> io::Result<()> {
    writeln!(
        output,
        "{{\"seq\":{sequence},\"time_ns\":{time_ns},\"op\":\"alloc\",\"id\":\"alloc-{}\",\"size\":{},\"tag\":\"{}\"}}",
        allocation.id, allocation.size, allocation.tag
    )
}

fn emit_free<W: Write>(output: &mut W, id: usize, sequence: u64, time_ns: u64) -> io::Result<()> {
    writeln!(
        output,
        "{{\"seq\":{sequence},\"time_ns\":{time_ns},\"op\":\"free\",\"id\":\"alloc-{id}\"}}"
    )
}

/// A tiny, specified PRNG keeps traces stable across platforms and crate versions.
struct SmallRng(u64);

impl SmallRng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        })
    }

    fn next(&mut self) -> u64 {
        let mut value = self.0;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        self.0 = value;
        value
    }

    fn below(&mut self, bound: u64) -> u64 {
        debug_assert!(bound > 0);
        self.next() % bound
    }
}
