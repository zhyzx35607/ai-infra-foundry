use cpu_quota_throttling_sim::{simulate, Config, Metrics, SchedulingPolicy, Workload};
use std::collections::BTreeMap;
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    match replay(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(Some(output)) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn replay(args: &[String]) -> Result<Option<String>, String> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(None);
    }

    let values = parse_args(args)?;
    let count = usize::try_from(number(&values, "tasks", 100)?)
        .map_err(|_| "task count exceeds platform limits".to_owned())?;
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
    let quotas = values
        .get("quotas")
        .map(String::as_str)
        .unwrap_or("50000")
        .split(',')
        .map(|value| {
            let quota = value
                .parse::<u64>()
                .map_err(|_| format!("invalid quota '{value}'"))?;
            if quota == 0 {
                return Err("quota values must be positive".to_owned());
            }
            Ok(quota)
        })
        .collect::<Result<Vec<_>, _>>()?;

    let workload = Workload::seeded(count, interval, min_demand, max_demand, seed)?;
    let mut results = Vec::with_capacity(quotas.len());
    for quota in quotas {
        let config = Config {
            quota_us: quota,
            period_us: period,
            burst_us: burst,
            horizon_us: horizon,
            policy,
        };
        results.push((quota, simulate(&config, &workload)?));
    }

    let scenario = Scenario {
        seed,
        task_count: workload.tasks.len(),
        arrival_interval_us: interval,
        min_demand_us: min_demand,
        max_demand_us: max_demand,
        period_us: period,
        burst_us: burst,
        horizon_us: horizon,
        policy,
    };
    Ok(Some(format_output(&scenario, &results)))
}

struct Scenario {
    seed: u64,
    task_count: usize,
    arrival_interval_us: u64,
    min_demand_us: u64,
    max_demand_us: u64,
    period_us: u64,
    burst_us: u64,
    horizon_us: u64,
    policy: SchedulingPolicy,
}

fn format_output(scenario: &Scenario, results: &[(u64, Metrics)]) -> String {
    let policy_name = match scenario.policy {
        SchedulingPolicy::Fifo => "fifo",
        SchedulingPolicy::ShortestJobFirst => "sjf",
    };
    let mut output = format!(
        "{{\"schema_version\":1,\"time_unit\":\"us\",\"seed\":{},\"task_count\":{},\"scenario\":{{\"arrival_interval_us\":{},\"min_demand_us\":{},\"max_demand_us\":{},\"period_us\":{},\"burst_us\":{},\"horizon_us\":{},\"policy\":\"{policy_name}\"}},\"results\":[",
        scenario.seed,
        scenario.task_count,
        scenario.arrival_interval_us,
        scenario.min_demand_us,
        scenario.max_demand_us,
        scenario.period_us,
        scenario.burst_us,
        scenario.horizon_us,
    );
    for (index, (quota, metrics)) in results.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        output.push_str(&format!(
            "{{\"quota_us\":{quota},\"completed_tasks\":{},\"incomplete_tasks\":{},\"completed_cpu_us\":{},\"available_runtime_us\":{},\"quota_runtime_consumed_us\":{},\"burst_runtime_consumed_us\":{},\"burst_credits_added_us\":{},\"burst_bank_remaining_us\":{},\"consumed_runtime_us\":{},\"throttled_us\":{},\"utilization_percent_milli\":{},\"mean_queue_delay_us\":{},\"p50_latency_us\":{},\"p95_latency_us\":{},\"p99_latency_us\":{}}}",
            metrics.completed_tasks,
            metrics.incomplete_tasks,
            metrics.completed_cpu_us,
            metrics.available_runtime_us,
            metrics.quota_runtime_consumed_us,
            metrics.burst_runtime_consumed_us,
            metrics.burst_credits_added_us,
            metrics.burst_bank_remaining_us,
            metrics.consumed_runtime_us,
            metrics.throttled_us,
            metrics.utilization_percent_milli,
            metrics.mean_queue_delay_us,
            metrics.p50_latency_us,
            metrics.p95_latency_us,
            metrics.p99_latency_us,
        ));
    }
    output.push_str("]}");
    output
}

fn parse_args(args: &[String]) -> Result<BTreeMap<String, String>, String> {
    const KNOWN_OPTIONS: [&str; 10] = [
        "quotas",
        "period",
        "burst",
        "horizon",
        "tasks",
        "arrival-interval",
        "min-demand",
        "max-demand",
        "seed",
        "policy",
    ];

    let mut values = BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        let key = args[index]
            .strip_prefix("--")
            .ok_or_else(|| format!("expected option, got '{}'", args[index]))?;
        if !KNOWN_OPTIONS.contains(&key) {
            return Err(format!("unknown option '--{key}'"));
        }
        let value = args
            .get(index + 1)
            .filter(|value| !value.starts_with("--"))
            .ok_or_else(|| format!("missing value for --{key}"))?;
        if values.insert(key.to_owned(), value.clone()).is_some() {
            return Err(format!("duplicate option --{key}"));
        }
        index += 2;
    }
    Ok(values)
}

fn number(values: &BTreeMap<String, String>, key: &str, default: u64) -> Result<u64, String> {
    values.get(key).map_or(Ok(default), |value| {
        value
            .parse()
            .map_err(|_| format!("invalid value for --{key}"))
    })
}

fn usage() -> &'static str {
    "cpu-quota-throttling-sim [--quotas US,US] [--period US] [--burst US] [--horizon US] [--tasks N] [--arrival-interval US] [--min-demand US] [--max-demand US] [--seed N] [--policy fifo|sjf]"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_scenario_emits_identical_json_and_preserves_quota_order() {
        let args = [
            "--quotas",
            "1000,500",
            "--period",
            "1000",
            "--horizon",
            "5000",
            "--tasks",
            "8",
            "--seed",
            "42",
        ]
        .map(str::to_owned);
        let first = replay(&args).unwrap().unwrap();
        let second = replay(&args).unwrap().unwrap();

        assert_eq!(first, second);
        assert!(first.starts_with(
            "{\"schema_version\":1,\"time_unit\":\"us\",\"seed\":42,\"task_count\":8"
        ));
        assert!(first.contains("\"results\":[{\"quota_us\":1000,"));
        assert!(first.contains("},{\"quota_us\":500,"));
    }

    #[test]
    fn invalid_or_unknown_cli_options_fail_clearly() {
        assert!(parse_args(&["--mystery".to_owned(), "1".to_owned()])
            .unwrap_err()
            .contains("unknown option"));
        assert!(parse_args(&["--seed".to_owned()])
            .unwrap_err()
            .contains("missing value"));
        assert!(
            replay(&["--quotas".to_owned(), "100,not-a-number".to_owned()])
                .unwrap_err()
                .contains("invalid quota")
        );
    }
}
