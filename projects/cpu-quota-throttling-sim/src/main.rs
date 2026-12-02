use cpu_quota_throttling_sim::{simulate, Config, SchedulingPolicy, Workload};
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let values = parse_args(&args)?;
    let count = usize::try_from(number(&values, "tasks", 100)?).map_err(|_| "task count exceeds platform limits".to_owned())?;
    let interval = number(&values, "arrival-interval", 100_000)?;
    let min_demand = number(&values, "min-demand", 1_000)?;
    let max_demand = number(&values, "max-demand", 10_000)?;
    let seed = number(&values, "seed", 1)?;
    let period = number(&values, "period", 100_000)?;
    let horizon = number(&values, "horizon", 1_000_000)?;
    let burst = number(&values, "burst", 0)?;
    let policy = match values.get("policy").map(String::as_str).unwrap_or("fifo") {
        "fifo" => SchedulingPolicy::Fifo,
        "sjf" => SchedulingPolicy::ShortestJobFirst,
        other => return Err(format!("unknown policy '{other}', use fifo or sjf")),
    };
    let quotas = values.get("quotas").map(String::as_str).unwrap_or("50000").split(',')
        .map(|value| value.parse::<u64>().map_err(|_| format!("invalid quota '{value}'")))
        .collect::<Result<Vec<_>, _>>()?;
    if quotas.is_empty() { return Err("at least one quota is required".into()); }
    let workload = Workload::seeded(count, interval, min_demand, max_demand, seed)?;
    let mut output = format!("{{\"seed\":{seed},\"task_count\":{},\"results\":[", workload.tasks.len());
    for (index, quota) in quotas.iter().enumerate() {
        if index > 0 { output.push(','); }
        let config = Config { quota_us: *quota, period_us: period, burst_us: burst, horizon_us: horizon, policy };
        let metrics = simulate(&config, &workload)?;
        output.push_str(&format!("{{\"quota_us\":{},\"period_us\":{},\"burst_us\":{},\"policy\":\"{}\",\"completed_tasks\":{},\"incomplete_tasks\":{},\"completed_cpu_us\":{},\"available_runtime_us\":{},\"consumed_runtime_us\":{},\"throttled_us\":{},\"utilization_percent_milli\":{},\"mean_queue_delay_us\":{},\"p50_latency_us\":{},\"p95_latency_us\":{},\"p99_latency_us\":{}}}", quota, period, burst, if policy == SchedulingPolicy::Fifo { "fifo" } else { "sjf" }, metrics.completed_tasks, metrics.incomplete_tasks, metrics.completed_cpu_us, metrics.available_runtime_us, metrics.consumed_runtime_us, metrics.throttled_us, metrics.utilization_percent_milli, metrics.mean_queue_delay_us, metrics.p50_latency_us, metrics.p95_latency_us, metrics.p99_latency_us));
    }
    output.push_str("]}");
    println!("{output}");
    Ok(())
}

fn parse_args(args: &[String]) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut values = std::collections::BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--help" || args[index] == "-h" {
            println!("cpu-quota-throttling-sim [--quotas US,US] [--period US] [--burst US] [--horizon US] [--tasks N] [--arrival-interval US] [--min-demand US] [--max-demand US] [--seed N] [--policy fifo|sjf]");
            std::process::exit(0);
        }
        let key = args[index].strip_prefix("--").ok_or_else(|| format!("expected option, got '{}'", args[index]))?;
        let value = args.get(index + 1).ok_or_else(|| format!("missing value for --{key}"))?;
        if values.insert(key.to_owned(), value.clone()).is_some() { return Err(format!("duplicate option --{key}")); }
        index += 2;
    }
    Ok(values)
}

fn number(values: &std::collections::BTreeMap<String, String>, key: &str, default: u64) -> Result<u64, String> {
    values.get(key).map_or(Ok(default), |value| value.parse().map_err(|_| format!("invalid value for --{key}")))
}
