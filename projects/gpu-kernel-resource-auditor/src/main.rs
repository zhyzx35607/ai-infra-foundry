use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    schema_version: u32,
    kernel: Kernel,
    launch: Launch,
    device: Device,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kernel {
    name: String,
    registers_per_thread: u64,
    static_shared_bytes: u64,
    dynamic_shared_bytes: u64,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    block: [u64; 3],
    grid: [u64; 3],
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    architecture: String,
    max_threads_per_block: u64,
    max_block_dimensions: [u64; 3],
    max_grid_dimensions: [u64; 3],
    shared_memory_per_block: u64,
    registers_per_multiprocessor: u64,
    max_threads_per_multiprocessor: u64,
    max_blocks_per_multiprocessor: u64,
    multiprocessor_count: u64,
}
#[derive(Debug, Serialize)]
struct Diagnostic {
    severity: &'static str,
    field: String,
    code: &'static str,
    message: String,
    certainty: &'static str,
}
#[derive(Debug, Serialize)]
struct Output {
    schema_version: u32,
    kernel: String,
    architecture: String,
    classification: &'static str,
    diagnostics: Vec<Diagnostic>,
    occupancy: Occupancy,
}
#[derive(Debug, Serialize)]
struct Occupancy {
    estimated_min_blocks_per_sm: u64,
    estimated_max_blocks_per_sm: u64,
    basis: &'static str,
}

fn diag(
    out: &mut Vec<Diagnostic>,
    severity: &'static str,
    field: impl Into<String>,
    code: &'static str,
    message: impl Into<String>,
    certainty: &'static str,
) {
    out.push(Diagnostic {
        severity,
        field: field.into(),
        code,
        message: message.into(),
        certainty,
    });
}
fn product3(v: [u64; 3]) -> Option<u64> {
    v[0].checked_mul(v[1])?.checked_mul(v[2])
}
fn analyze(input: Result<Input, String>) -> Output {
    let input = match input {
        Ok(v) => v,
        Err(e) => {
            return Output {
                schema_version: 1,
                kernel: String::new(),
                architecture: String::new(),
                classification: "rejected",
                diagnostics: vec![Diagnostic {
                    severity: "error",
                    field: "$".into(),
                    code: "malformed_schema",
                    message: e,
                    certainty: "exact",
                }],
                occupancy: Occupancy {
                    estimated_min_blocks_per_sm: 0,
                    estimated_max_blocks_per_sm: 0,
                    basis: "unavailable",
                },
            }
        }
    };
    let mut d = Vec::new();
    if input.schema_version != 1 {
        diag(
            &mut d,
            "error",
            "schema_version",
            "unsupported_version",
            "Only schema_version 1 is supported",
            "exact",
        );
    }
    if input.kernel.name.trim().is_empty() {
        diag(
            &mut d,
            "error",
            "kernel.name",
            "empty_name",
            "Kernel name must not be empty",
            "exact",
        );
    }
    let block_threads = product3(input.launch.block);
    let _grid_blocks = product3(input.launch.grid);
    if block_threads.is_none() {
        diag(
            &mut d,
            "error",
            "launch.block",
            "arithmetic_overflow",
            "Block thread product overflows u64",
            "exact",
        );
    }
    if _grid_blocks.is_none() {
        diag(
            &mut d,
            "error",
            "launch.grid",
            "arithmetic_overflow",
            "Grid block product overflows u64",
            "exact",
        );
    }
    for i in 0..3 {
        if input.launch.block[i] == 0 {
            diag(
                &mut d,
                "error",
                format!("launch.block[{i}]"),
                "zero_dimension",
                "Block dimensions must be positive",
                "exact",
            );
        }
        if input.launch.grid[i] == 0 {
            diag(
                &mut d,
                "error",
                format!("launch.grid[{i}]"),
                "zero_dimension",
                "Grid dimensions must be positive",
                "exact",
            );
        }
        if input.launch.block[i] > input.device.max_block_dimensions[i] {
            diag(
                &mut d,
                "error",
                format!("launch.block[{i}]"),
                "block_dimension_limit",
                "Block dimension exceeds device limit",
                "exact",
            );
        }
        if input.launch.grid[i] > input.device.max_grid_dimensions[i] {
            diag(
                &mut d,
                "error",
                format!("launch.grid[{i}]"),
                "grid_dimension_limit",
                "Grid dimension exceeds device limit",
                "exact",
            );
        }
    }
    if let Some(n) = block_threads {
        if n > input.device.max_threads_per_block {
            diag(
                &mut d,
                "error",
                "launch.block",
                "threads_per_block_limit",
                "Threads per block exceed device limit",
                "exact",
            );
        }
    }
    let shared = input
        .kernel
        .static_shared_bytes
        .checked_add(input.kernel.dynamic_shared_bytes);
    if shared.is_none() {
        diag(
            &mut d,
            "error",
            "kernel.dynamic_shared_bytes",
            "arithmetic_overflow",
            "Total shared-memory requirement overflows u64",
            "exact",
        );
    }
    if let Some(n) = shared {
        if n > input.device.shared_memory_per_block {
            diag(
                &mut d,
                "error",
                "kernel.dynamic_shared_bytes",
                "shared_memory_limit",
                "Static plus dynamic shared memory exceeds per-block limit",
                "exact",
            );
        }
    }
    if input.device.max_blocks_per_multiprocessor == 0
        || input.device.max_threads_per_multiprocessor == 0
        || input.device.multiprocessor_count == 0
    {
        diag(
            &mut d,
            "error",
            "device",
            "invalid_device_limits",
            "SM count, thread capacity and block capacity must be positive",
            "exact",
        );
    }
    let regs_per_block =
        block_threads.and_then(|t| t.checked_mul(input.kernel.registers_per_thread));
    if block_threads.is_some() && regs_per_block.is_none() {
        diag(
            &mut d,
            "error",
            "kernel.registers_per_thread",
            "arithmetic_overflow",
            "Register estimate per block overflows u64",
            "exact",
        );
    }
    let mut max_blocks = input.device.max_blocks_per_multiprocessor;
    let mut min_blocks = 0;
    if let (Some(threads), Some(regs), Some(shared)) = (block_threads, regs_per_block, shared) {
        if threads > 0 && input.device.max_threads_per_multiprocessor > 0 {
            max_blocks = max_blocks.min(input.device.max_threads_per_multiprocessor / threads);
        }
        if regs > 0 && input.device.registers_per_multiprocessor > 0 {
            max_blocks = max_blocks.min(input.device.registers_per_multiprocessor / regs);
        }
        if shared > 0 && input.device.shared_memory_per_block > 0 {
            max_blocks = max_blocks.min(input.device.shared_memory_per_block / shared);
        }
        min_blocks = max_blocks;
    }
    if !d.iter().any(|x| x.severity == "error") {
        diag(&mut d,"estimate","kernel.registers_per_thread","occupancy_estimate","Occupancy bounds use declared register counts without allocation granularity, compiler spills, or scheduling effects","estimate");
    }
    let classification = if d.iter().any(|x| x.severity == "error") {
        "rejected"
    } else {
        "accepted"
    };
    Output { schema_version:1, kernel:input.kernel.name, architecture:input.device.architecture, classification, diagnostics:d, occupancy:Occupancy { estimated_min_blocks_per_sm:min_blocks, estimated_max_blocks_per_sm:max_blocks, basis:"resource-capacity upper bound from declared per-thread registers and per-block shared memory; excludes allocation granularity and compiler effects" } }
}
fn main() {
    for line in io::stdin().lock().lines() {
        match line {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => {
                let parsed = serde_json::from_str::<Input>(&line).map_err(|e| e.to_string());
                println!(
                    "{}",
                    serde_json::to_string(&analyze(parsed)).expect("serialize output")
                );
            }
            Err(e) => {
                let out = analyze(Err(e.to_string()));
                println!("{}", serde_json::to_string(&out).expect("serialize output"));
            }
        }
    }
}
