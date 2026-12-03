//! Deterministic microbenchmarks for representative integer-set shapes.
//!
//! This is intentionally dependency-free so the same workloads can be run from
//! the crate's CLI in constrained build environments.

use std::hint::black_box;
use std::time::{Duration, Instant};

use crate::{codec, BitmapSet};

const BENCH_WINDOW: Duration = Duration::from_millis(120);

struct Workload {
    name: &'static str,
    left: Vec<u32>,
    right: Vec<u32>,
}

impl Workload {
    fn build(name: &'static str, left: Vec<u32>, right: Vec<u32>) -> Self {
        Self { name, left, right }
    }
}

/// Run sparse, dense, clustered, and fragmented/adversarial workloads.
pub fn run() {
    println!("workload     values     serialized_bytes   build_values/s   mixed_ops/s");
    for workload in workloads() {
        run_one(&workload);
    }
}

fn run_one(workload: &Workload) {
    let build_start = Instant::now();
    let mut left = BitmapSet::new();
    for value in workload.left.iter().copied() {
        black_box(left.insert(value));
    }
    let mut right = BitmapSet::new();
    for value in workload.right.iter().copied() {
        black_box(right.insert(value));
    }
    let build_elapsed = build_start.elapsed().as_secs_f64().max(f64::EPSILON);
    let total_values = workload.left.len() + workload.right.len();
    let build_rate = total_values as f64 / build_elapsed;
    let encoded_bytes = codec::encode(&left).len() + codec::encode(&right).len();
    let mixed_rate = measure_mixed(&left, &right);
    println!(
        "{:<12} {:>8} {:>18} {:>16.0} {:>14.0}",
        workload.name, total_values, encoded_bytes, build_rate, mixed_rate
    );
}

/// A mixed batch executes three point queries and four set kernels. Throughput
/// is reported in individual operations/second, not batches/second.
fn measure_mixed(left: &BitmapSet, right: &BitmapSet) -> f64 {
    let mut seed = 0x9e37_79b9_u32;
    let mut operations = 0_u64;
    let started = Instant::now();
    while started.elapsed() < BENCH_WINDOW {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        black_box(left.contains(black_box(seed)));
        black_box(left.rank(black_box(seed)));
        black_box(left.select(black_box(31)));
        black_box(left.union(black_box(right)));
        black_box(left.intersection(black_box(right)));
        black_box(left.difference(black_box(right)));
        black_box(left.intersection_cardinality(black_box(right)));
        operations += 7;
    }
    operations as f64 / started.elapsed().as_secs_f64().max(f64::EPSILON)
}

fn workloads() -> [Workload; 4] {
    [
        Workload::build(
            "sparse",
            sparse(12_000, 0x1234_5678),
            sparse(12_000, 0x8765_4321),
        ),
        Workload::build("dense", dense(196_608, 32_768), dense(196_608, 98_304)),
        Workload::build(
            "clustered",
            clustered(48, 1_024, 0x0bad_f00d, 0),
            clustered(48, 1_024, 0x0bad_f00d, 512),
        ),
        Workload::build(
            "adversarial",
            fragmented(8, 4_097, 0x5555_aaaa),
            fragmented(8, 4_097, 0x5555_aaab),
        ),
    ]
}

fn sparse(count: usize, mut state: u32) -> Vec<u32> {
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        // A full-width LCG gives a deterministic, broadly distributed sparse set.
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        values.push(state);
    }
    values
}

fn dense(count: u32, offset: u32) -> Vec<u32> {
    (0..count).map(|value| value.wrapping_add(offset)).collect()
}

fn clustered(groups: u32, width: u32, seed: u32, shift: u32) -> Vec<u32> {
    let mut values = Vec::with_capacity((groups * width) as usize);
    for group in 0..groups {
        let base = group
            .wrapping_mul(1_000_003)
            .wrapping_add(seed & 0xffff_0000);
        values.extend((0..width).map(|offset| base.wrapping_add(offset + shift)));
    }
    values
}

fn fragmented(groups: u32, per_group: u32, seed: u32) -> Vec<u32> {
    let mut values = Vec::with_capacity((groups * per_group) as usize);
    for group in 0..groups {
        let base = group.wrapping_mul(65_537).wrapping_add(seed & 0xffff_0000);
        // Opposite parities create interleaved values, many tiny runs, and a
        // cardinality just above the array/bitmap payload cost crossover.
        values.extend((0..per_group).map(|index| base.wrapping_add(index * 2 + (seed & 1))));
    }
    values
}
