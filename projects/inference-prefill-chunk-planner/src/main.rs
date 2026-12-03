use prefill_planner::{
    simulate, AcceleratorCapacity, Metrics, Policy, Request, SchedulingPolicy, Workload,
};
use std::{cmp::Ordering, env, process};

const DEFAULT_CHUNK_SIZES: &[u32] = &[32, 64, 128, 256, 512];

#[derive(Clone, Copy)]
struct Options {
    work_per_second: f64,
    prefill_work_per_token: f64,
    decode_work_per_token: f64,
    scheduler_overhead_seconds: f64,
    interactive_arrival_seconds: f64,
    interactive_prompt_tokens: u32,
    interactive_decode_tokens: u32,
    long_prefill_tokens: u32,
    long_prefill_decode_tokens: u32,
    prefill_arrival_seconds: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            work_per_second: 1_000.0,
            prefill_work_per_token: 1.0,
            decode_work_per_token: 5.0,
            scheduler_overhead_seconds: 0.001,
            interactive_arrival_seconds: 0.0,
            interactive_prompt_tokens: 1,
            interactive_decode_tokens: 40,
            long_prefill_tokens: 4_096,
            long_prefill_decode_tokens: 1,
            prefill_arrival_seconds: 0.01,
        }
    }
}

struct RankedResult {
    rank: usize,
    chunk_tokens: Option<u32>,
    scheduling: SchedulingPolicy,
    metrics: Metrics,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}\n\n{}", usage());
        process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "--help".to_string());
    if command == "--help" || command == "-h" {
        print!("{}", usage());
        return Ok(());
    }
    if command != "sweep" {
        return Err(format!("unknown command {command:?}; expected `sweep`"));
    }

    let (options, chunk_sizes, policies) = parse_sweep_args(args)?;
    let capacity = AcceleratorCapacity {
        work_per_second: options.work_per_second,
        prefill_work_per_token: options.prefill_work_per_token,
        decode_work_per_token: options.decode_work_per_token,
        scheduler_overhead_seconds: options.scheduler_overhead_seconds,
    };
    let workload = Workload {
        requests: vec![
            Request {
                id: "interactive".to_string(),
                arrival_seconds: options.interactive_arrival_seconds,
                prompt_tokens: options.interactive_prompt_tokens,
                decode_tokens: options.interactive_decode_tokens,
            },
            Request {
                id: "long_prefill".to_string(),
                arrival_seconds: options.prefill_arrival_seconds,
                prompt_tokens: options.long_prefill_tokens,
                decode_tokens: options.long_prefill_decode_tokens,
            },
        ],
    };

    let mut results = Vec::new();
    for scheduling in policies.iter().copied() {
        for chunk_tokens in std::iter::once(None).chain(chunk_sizes.iter().copied().map(Some)) {
            let policy = Policy {
                chunk_tokens,
                scheduling,
            };
            let metrics = simulate(&workload, &capacity, &policy)
                .map_err(|error| format!("simulation failed: {error}"))?;
            results.push(RankedResult {
                rank: 0,
                chunk_tokens,
                scheduling,
                metrics,
            });
        }
    }
    results.sort_by(compare_results);
    for (index, result) in results.iter_mut().enumerate() {
        result.rank = index + 1;
    }

    print_assumptions(&options, &chunk_sizes, &policies);
    print_results(&results);
    Ok(())
}

fn parse_sweep_args(
    args: impl Iterator<Item = String>,
) -> Result<(Options, Vec<u32>, Vec<SchedulingPolicy>), String> {
    let mut options = Options::default();
    let mut chunk_sizes = DEFAULT_CHUNK_SIZES.to_vec();
    let mut policies = vec![
        SchedulingPolicy::DecodePriority,
        SchedulingPolicy::RoundRobin,
    ];

    let mut raw_args = args.collect::<Vec<_>>();
    if let Some(index) = raw_args.iter().position(|arg| arg == "--input") {
        if index + 1 >= raw_args.len() {
            return Err("missing value for --input".to_string());
        }
        let path = raw_args.remove(index + 1);
        raw_args.remove(index);
        let contents = std::fs::read_to_string(&path)
            .map_err(|error| format!("could not read input {path:?}: {error}"))?;
        parse_fixture(&contents, &mut options, &mut chunk_sizes, &mut policies)?;
    }

    let mut args = raw_args.into_iter();
    while let Some(flag) = args.next() {
        if flag == "--help" || flag == "-h" {
            print!("{}", usage());
            process::exit(0);
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--work-per-second" => options.work_per_second = parse_f64(&flag, &value)?,
            "--prefill-work-per-token" => {
                options.prefill_work_per_token = parse_f64(&flag, &value)?
            }
            "--decode-work-per-token" => options.decode_work_per_token = parse_f64(&flag, &value)?,
            "--scheduler-overhead-seconds" => {
                options.scheduler_overhead_seconds = parse_f64(&flag, &value)?
            }
            "--interactive-arrival-seconds" => {
                options.interactive_arrival_seconds = parse_f64(&flag, &value)?
            }
            "--interactive-prompt-tokens" => {
                options.interactive_prompt_tokens = parse_u32(&flag, &value)?
            }
            "--interactive-decode-tokens" => {
                options.interactive_decode_tokens = parse_u32(&flag, &value)?
            }
            "--long-prefill-tokens" => options.long_prefill_tokens = parse_u32(&flag, &value)?,
            "--long-prefill-decode-tokens" => {
                options.long_prefill_decode_tokens = parse_u32(&flag, &value)?
            }
            "--prefill-arrival-seconds" => {
                options.prefill_arrival_seconds = parse_f64(&flag, &value)?
            }
            "--chunk-sizes" => chunk_sizes = parse_chunk_sizes(&value)?,
            "--scheduling" => policies = parse_policies(&value)?,
            _ => return Err(format!("unknown option {flag:?}")),
        }
    }

    Ok((options, chunk_sizes, policies))
}

fn parse_fixture(
    contents: &str,
    options: &mut Options,
    chunk_sizes: &mut Vec<u32>,
    policies: &mut Vec<SchedulingPolicy>,
) -> Result<(), String> {
    let mut seen = Vec::new();
    for (line_number, line) in contents.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("fixture line {} must use key=value", line_number + 1))?;
        let key = key.trim();
        let value = value.trim();
        if seen.contains(&key) {
            return Err(format!("duplicate fixture key {key:?}"));
        }
        seen.push(key);
        let field = format!("fixture {key}");
        match key {
            "work_per_second" => options.work_per_second = parse_f64(&field, value)?,
            "prefill_work_per_token" => options.prefill_work_per_token = parse_f64(&field, value)?,
            "decode_work_per_token" => options.decode_work_per_token = parse_f64(&field, value)?,
            "scheduler_overhead_seconds" => {
                options.scheduler_overhead_seconds = parse_f64(&field, value)?
            }
            "interactive_arrival_seconds" => {
                options.interactive_arrival_seconds = parse_f64(&field, value)?
            }
            "interactive_prompt_tokens" => {
                options.interactive_prompt_tokens = parse_u32(&field, value)?
            }
            "interactive_decode_tokens" => {
                options.interactive_decode_tokens = parse_u32(&field, value)?
            }
            "long_prefill_arrival_seconds" => {
                options.prefill_arrival_seconds = parse_f64(&field, value)?
            }
            "long_prefill_tokens" => options.long_prefill_tokens = parse_u32(&field, value)?,
            "long_prefill_decode_tokens" => {
                options.long_prefill_decode_tokens = parse_u32(&field, value)?
            }
            "chunk_sizes" => *chunk_sizes = parse_chunk_sizes(value)?,
            "scheduling" => *policies = parse_policies(value)?,
            _ => return Err(format!("unknown fixture key {key:?}")),
        }
    }
    Ok(())
}

fn parse_policies(value: &str) -> Result<Vec<SchedulingPolicy>, String> {
    match value {
        "both" => Ok(vec![
            SchedulingPolicy::DecodePriority,
            SchedulingPolicy::RoundRobin,
        ]),
        "decode-priority" => Ok(vec![SchedulingPolicy::DecodePriority]),
        "round-robin" => Ok(vec![SchedulingPolicy::RoundRobin]),
        _ => Err(format!("invalid scheduling policy {value:?}")),
    }
}

fn parse_f64(flag: &str, value: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .map_err(|_| format!("{flag} expects a number, got {value:?}"))
}

fn parse_u32(flag: &str, value: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .map_err(|_| format!("{flag} expects a nonnegative integer, got {value:?}"))
}

fn parse_chunk_sizes(value: &str) -> Result<Vec<u32>, String> {
    let mut chunks = value
        .split(',')
        .map(|part| parse_u32("--chunk-sizes", part.trim()))
        .collect::<Result<Vec<_>, _>>()?;
    if chunks.is_empty() {
        return Err("--chunk-sizes must contain at least one positive integer".to_string());
    }
    if chunks.contains(&0) {
        return Err("--chunk-sizes values must be positive integers".to_string());
    }
    chunks.sort_unstable();
    chunks.dedup();
    Ok(chunks)
}

fn compare_results(left: &RankedResult, right: &RankedResult) -> Ordering {
    left.metrics
        .max_decode_interruption_seconds
        .total_cmp(&right.metrics.max_decode_interruption_seconds)
        .then_with(|| {
            left.metrics
                .p95_decode_itl_seconds
                .unwrap_or(0.0)
                .total_cmp(&right.metrics.p95_decode_itl_seconds.unwrap_or(0.0))
        })
        .then_with(|| {
            left.metrics
                .p95_ttft_seconds
                .total_cmp(&right.metrics.p95_ttft_seconds)
        })
        .then_with(|| {
            left.metrics
                .prefill_duration_seconds
                .total_cmp(&right.metrics.prefill_duration_seconds)
        })
        .then_with(|| left.chunk_tokens.cmp(&right.chunk_tokens))
        .then_with(|| policy_name(left.scheduling).cmp(policy_name(right.scheduling)))
}

fn print_assumptions(options: &Options, chunk_sizes: &[u32], policies: &[SchedulingPolicy]) {
    println!("# model=one work-conserving accelerator lane; deterministic fixed token costs");
    println!(
        "# capacity=work_per_second:{:.9},prefill_work_per_token:{:.9},decode_work_per_token:{:.9},scheduler_overhead_seconds:{:.9}",
        options.work_per_second,
        options.prefill_work_per_token,
        options.decode_work_per_token,
        options.scheduler_overhead_seconds
    );
    println!(
        "# workload=interactive(arrival:{:.9},prompt_tokens:{},decode_tokens:{});long_prefill(arrival:{:.9},prompt_tokens:{},decode_tokens:{})",
        options.interactive_arrival_seconds,
        options.interactive_prompt_tokens,
        options.interactive_decode_tokens,
        options.prefill_arrival_seconds,
        options.long_prefill_tokens,
        options.long_prefill_decode_tokens
    );
    println!(
        "# sweep=unchunked plus chunk_tokens:{},scheduling:{}",
        join_u32(chunk_sizes),
        policies
            .iter()
            .map(|policy| policy_name(*policy))
            .collect::<Vec<_>>()
            .join("|")
    );
    println!("# metrics=TTFT is arrival-to-first-decode-completion; ITL is token-completion-to-token-completion; interruption=max(0,max_ITL-baseline_ITL)");
    println!("# percentiles=nearest-rank ceil(p*n)");
    println!("# rank=maximum decode interruption, p95 decode ITL, p95 TTFT, prefill duration (ascending)");
}

fn print_results(results: &[RankedResult]) {
    println!("rank,chunk_tokens,scheduling,mean_ttft_seconds,p50_ttft_seconds,p95_ttft_seconds,max_ttft_seconds,baseline_decode_itl_seconds,mean_decode_itl_seconds,p50_decode_itl_seconds,p95_decode_itl_seconds,max_decode_itl_seconds,max_decode_interruption_seconds,mean_prefill_queue_wait_seconds,max_prefill_queue_wait_seconds,prefill_duration_seconds,prefill_useful_service_seconds,decode_useful_service_seconds,prefill_scheduler_overhead_seconds,scheduler_overhead_seconds,run_duration_seconds,utilization,occupied_utilization,decoded_tokens");
    for result in results {
        let metrics = &result.metrics;
        println!(
            "{},{},{},{:.9},{:.9},{:.9},{:.9},{:.9},{},{},{},{},{:.9},{:.9},{:.9},{:.9},{:.9},{:.9},{:.9},{:.9},{:.9},{:.9},{:.9},{}",
            result.rank,
            result.chunk_tokens.map_or_else(|| "none".to_string(), |n| n.to_string()),
            policy_name(result.scheduling),
            metrics.mean_ttft_seconds,
            metrics.p50_ttft_seconds,
            metrics.p95_ttft_seconds,
            metrics.max_ttft_seconds,
            metrics.baseline_decode_itl_seconds,
            optional_number(metrics.mean_decode_itl_seconds),
            optional_number(metrics.p50_decode_itl_seconds),
            optional_number(metrics.p95_decode_itl_seconds),
            optional_number(metrics.max_decode_itl_seconds),
            metrics.max_decode_interruption_seconds,
            metrics.mean_prefill_queue_wait_seconds,
            metrics.max_prefill_queue_wait_seconds,
            metrics.prefill_duration_seconds,
            metrics.prefill_useful_service_seconds,
            metrics.decode_useful_service_seconds,
            metrics.prefill_scheduler_overhead_seconds,
            metrics.scheduler_overhead_seconds,
            metrics.run_duration_seconds,
            metrics.utilization,
            metrics.occupied_utilization,
            metrics.decoded_tokens
        );
    }
}

fn optional_number(value: Option<f64>) -> String {
    value.map_or_else(String::new, |number| format!("{number:.9}"))
}

fn join_u32(values: &[u32]) -> String {
    values
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join("|")
}

fn policy_name(policy: SchedulingPolicy) -> &'static str {
    match policy {
        SchedulingPolicy::DecodePriority => "decode-priority",
        SchedulingPolicy::RoundRobin => "round-robin",
    }
}

fn usage() -> &'static str {
    "Usage: prefill-planner sweep [options]\n\n\
Deterministically compare prefill chunk sizes against decode work. The controlled\n\
fixture starts a decode stream at t=0, then arrives a long prefill at t=0.01s.\n\n\
Options:\n\
  --input PATH                        Load key=value workload and capacity assumptions\n\
  --chunk-sizes N,...                 Chunk sizes to compare (default: 32,64,128,256,512)\n\
  --scheduling POLICY                 both, decode-priority, or round-robin\n\
  --work-per-second N                 Accelerator work units per second\n\
  --prefill-work-per-token N          Work units per prompt token\n\
  --decode-work-per-token N           Work units per output token\n\
  --scheduler-overhead-seconds N     Overhead charged per dispatch\n\
  --interactive-arrival-seconds N    Interactive request arrival time\n\
  --interactive-prompt-tokens N      Initial interactive prompt length\n\
  --interactive-decode-tokens N      Interactive output length\n\
  --long-prefill-tokens N            Long prompt length\n\
  --long-prefill-decode-tokens N     Output tokens for the long-prompt request (default: 1)\n\
  --prefill-arrival-seconds N        Long prefill arrival time\n\
  -h, --help                          Show this help\n"
}
