use gpu_kernel_autotune::{search, Device, KernelResources, PlanInput, Search, Workload};
use std::time::Instant;

fn main() {
    let seed = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(42_u64);
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let input = PlanInput {
        schema_version: 1,
        workload: Workload {
            name: "seeded-vector".into(),
            elements: 1 + next() % 1_000_000,
            bytes_per_element: 4,
        },
        resources: KernelResources {
            registers_per_thread: 32,
            static_shared_memory: 0,
        },
        device: Device {
            name: "portable-sim".into(),
            max_threads_per_block: 1024,
            max_block_dim: [1024, 1024, 64],
            max_grid_dim: [2147483647, 65535, 65535],
            shared_memory_per_block: 49152,
            registers_per_sm: 65536,
            shared_memory_per_sm: 98304,
            max_threads_per_sm: 2048,
            max_blocks_per_sm: 16,
            multiprocessors: 80,
        },
        search: Search {
            block_sizes: vec![32, 64, 128, 256, 512, 1024, 2048],
            shared_memory: vec![0, 1024, 8192, 65536],
        },
        timings: vec![],
        seed,
    };
    let start = Instant::now();
    let plan = search(&input).expect("valid synthetic input");
    let elapsed = start.elapsed();
    println!("seed={} elements={} examined={} feasible={} rejected={} reduction={:.1}% elapsed_us={} candidates_per_second={:.0}", seed, input.workload.elements, plan.examined, plan.candidates.len(), plan.rejected.len(), (plan.rejected.len() as f64 / plan.examined as f64) * 100.0, elapsed.as_micros(), plan.examined as f64 / elapsed.as_secs_f64());
}
