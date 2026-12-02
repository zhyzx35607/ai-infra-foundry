use serde::{Deserialize, Serialize};
use std::{env, fs, process};

const MAX_WARP_WIDTH: usize = 64;
const MAX_BRANCHES: usize = 4096;
const MAX_PATH_STEPS: u64 = 1_000_000;

#[derive(Debug, Deserialize, Serialize)]
struct Trace {
    warp_width: usize,
    branches: Vec<Branch>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Branch {
    name: String,
    then_lanes: u64,
    then_steps: u64,
    else_steps: u64,
}

#[derive(Debug, Serialize)]
struct BranchResult {
    name: String,
    then_lanes: u32,
    else_lanes: u32,
    serialized_work: u64,
    active_lane_work: u64,
    lane_efficiency: f64,
    divergent: bool,
}

#[derive(Debug, Serialize)]
struct Report {
    warp_width: usize,
    branch_count: usize,
    serialized_work: u64,
    active_lane_work: u64,
    active_lane_efficiency: f64,
    divergent_branches: usize,
    reconvergence_assumption: &'static str,
    branches: Vec<BranchResult>,
}

fn analyze(trace: Trace) -> Result<Report, String> {
    if !(1..=MAX_WARP_WIDTH).contains(&trace.warp_width) {
        return Err(format!("warp_width must be between 1 and {MAX_WARP_WIDTH}"));
    }
    if trace.branches.len() > MAX_BRANCHES {
        return Err(format!("branch count exceeds limit of {MAX_BRANCHES}"));
    }
    let full = if trace.warp_width == 64 {
        u64::MAX
    } else {
        (1u64 << trace.warp_width) - 1
    };
    let mut results = Vec::with_capacity(trace.branches.len());
    let (mut total_serial, mut total_active, mut divergent) = (0u64, 0u64, 0usize);
    for (i, branch) in trace.branches.into_iter().enumerate() {
        if branch.name.len() > 128 {
            return Err(format!("branch {i} name exceeds 128 bytes"));
        }
        if branch.then_lanes & !full != 0 {
            return Err(format!(
                "branch {i} then_lanes mask has bits outside warp width {}",
                trace.warp_width
            ));
        }
        if branch.then_steps > MAX_PATH_STEPS || branch.else_steps > MAX_PATH_STEPS {
            return Err(format!(
                "branch {i} path length exceeds limit of {MAX_PATH_STEPS}"
            ));
        }
        let then_count = branch.then_lanes.count_ones();
        let else_count = trace.warp_width as u32 - then_count;
        let serial = branch
            .then_steps
            .checked_add(branch.else_steps)
            .ok_or("serialized work overflow")?;
        let active = (then_count as u64)
            .checked_mul(branch.then_steps)
            .and_then(|x| x.checked_add((else_count as u64).checked_mul(branch.else_steps)?))
            .ok_or("active-lane work overflow")?;
        let efficiency = if serial == 0 {
            1.0
        } else {
            active as f64 / (trace.warp_width as f64 * serial as f64)
        };
        let is_divergent = then_count != 0 && else_count != 0;
        total_serial = total_serial
            .checked_add(serial)
            .ok_or("aggregate serialized work overflow")?;
        total_active = total_active
            .checked_add(active)
            .ok_or("aggregate active-lane work overflow")?;
        divergent += usize::from(is_divergent);
        results.push(BranchResult {
            name: branch.name,
            then_lanes: then_count,
            else_lanes: else_count,
            serialized_work: serial,
            active_lane_work: active,
            lane_efficiency: efficiency,
            divergent: is_divergent,
        });
    }
    let denom = (trace.warp_width as u64)
        .checked_mul(total_serial)
        .ok_or("aggregate denominator overflow")?;
    Ok(Report { warp_width: trace.warp_width, branch_count: results.len(), serialized_work: total_serial,
        active_lane_work: total_active, active_lane_efficiency: if denom == 0 { 1.0 } else { total_active as f64 / denom as f64 },
        divergent_branches: divergent, reconvergence_assumption: "Each branch executes then and else paths serially when their lane mask is non-empty, then reconverges immediately; branches are independent trace entries.", branches: results })
}

fn generate(width: usize, seed: u64, pattern: &str) -> Result<Trace, String> {
    if !(1..=MAX_WARP_WIDTH).contains(&width) {
        return Err(format!("warp width must be between 1 and {MAX_WARP_WIDTH}"));
    }
    let mut state = seed;
    let next = |state: &mut u64| {
        *state = state.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    };
    let full = if width == 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    };
    let mut branches = Vec::with_capacity(8);
    for i in 0..8 {
        let mask = match pattern {
            "uniform-then" => full,
            "uniform-else" => 0,
            "alternating" => (0..width)
                .filter(|lane| lane % 2 == 0)
                .fold(0u64, |m, lane| m | (1u64 << lane)),
            "split" => full >> 1,
            "random" => next(&mut state) & full,
            _ => {
                return Err(
                    "pattern must be uniform-then, uniform-else, alternating, split, or random"
                        .into(),
                )
            }
        };
        branches.push(Branch {
            name: format!("branch-{i}"),
            then_lanes: mask,
            then_steps: 3 + (next(&mut state) % 8),
            else_steps: 2 + (next(&mut state) % 7),
        });
    }
    Ok(Trace {
        warp_width: width,
        branches,
    })
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("analyze") if args.len() == 3 => {
            let raw =
                fs::read_to_string(&args[2]).map_err(|e| format!("cannot read trace: {e}"))?;
            let trace: Trace =
                serde_json::from_str(&raw).map_err(|e| format!("invalid trace JSON: {e}"))?;
            println!(
                "{}",
                serde_json::to_string_pretty(&analyze(trace)?).map_err(|e| e.to_string())?
            );
        }
        Some("generate") if args.len() == 5 => {
            let width = args[2]
                .parse()
                .map_err(|_| "warp width must be an integer")?;
            let seed = args[3]
                .parse()
                .map_err(|_| "seed must be an unsigned integer")?;
            let trace = generate(width, seed, &args[4])?;
            println!(
                "{}",
                serde_json::to_string_pretty(&trace).map_err(|e| e.to_string())?
            );
        }
        _ => {
            return Err(
                "usage: warp-analyzer analyze TRACE.json | generate WARP_WIDTH SEED PATTERN".into(),
            )
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn one(mask: u64) -> Report {
        analyze(Trace {
            warp_width: 4,
            branches: vec![Branch {
                name: "fixture".into(),
                then_lanes: mask,
                then_steps: 3,
                else_steps: 2,
            }],
        })
        .unwrap()
    }
    #[test]
    fn exact_execution_masks_for_uniform_alternating_and_split() {
        let uniform = one(0b1111);
        assert_eq!((uniform.serialized_work, uniform.active_lane_work), (5, 12));
        let alternating = one(0b0101);
        assert_eq!(
            (alternating.serialized_work, alternating.active_lane_work),
            (5, 10)
        );
        let split = one(0b0011);
        assert_eq!((split.serialized_work, split.active_lane_work), (5, 10));
        assert!((alternating.active_lane_efficiency - 0.5).abs() < f64::EPSILON);
    }
    #[test]
    fn rejects_out_of_range_lane_masks_and_oversized_traces() {
        let bad = Trace {
            warp_width: 4,
            branches: vec![Branch {
                name: "bad".into(),
                then_lanes: 16,
                then_steps: 1,
                else_steps: 1,
            }],
        };
        assert!(analyze(bad).unwrap_err().contains("outside warp width"));
        let too_many = Trace {
            warp_width: 4,
            branches: (0..=MAX_BRANCHES)
                .map(|_| Branch {
                    name: "b".into(),
                    then_lanes: 0,
                    then_steps: 0,
                    else_steps: 0,
                })
                .collect(),
        };
        assert!(analyze(too_many)
            .unwrap_err()
            .contains("branch count exceeds limit"));
    }
    #[test]
    fn seeded_generation_is_repeatable() {
        assert_eq!(
            serde_json::to_string(&generate(32, 1234, "random").unwrap()).unwrap(),
            serde_json::to_string(&generate(32, 1234, "random").unwrap()).unwrap()
        );
    }
}
