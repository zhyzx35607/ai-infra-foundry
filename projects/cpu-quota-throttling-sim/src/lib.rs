use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchedulingPolicy {
    Fifo,
    ShortestJobFirst,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub arrival_us: u64,
    pub cpu_demand_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workload {
    pub tasks: Vec<Task>,
    pub seed: u64,
}

impl Workload {
    pub fn seeded(task_count: usize, interval_us: u64, min_demand_us: u64, max_demand_us: u64, seed: u64) -> Result<Self, String> {
        if interval_us == 0 || min_demand_us == 0 || min_demand_us > max_demand_us {
            return Err("interval and demands must be positive, with min <= max".into());
        }
        let mut rng = seed;
        let mut tasks = Vec::with_capacity(task_count);
        for _ in 0..task_count {
            let arrival = next_random(&mut rng) % interval_us;
            let demand = min_demand_us + next_random(&mut rng) % (max_demand_us - min_demand_us + 1);
            tasks.push(Task { arrival_us: arrival, cpu_demand_us: demand });
        }
        tasks.sort_by_key(|task| task.arrival_us);
        Ok(Self { tasks, seed })
    }
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d049bb133111eb);
    value ^ (value >> 31)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub quota_us: u64,
    pub period_us: u64,
    pub burst_us: u64,
    pub horizon_us: u64,
    pub policy: SchedulingPolicy,
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.quota_us == 0 || self.period_us == 0 || self.horizon_us == 0 {
            return Err("quota, period, and horizon must be positive".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub completed_tasks: usize,
    pub incomplete_tasks: usize,
    pub completed_cpu_us: u64,
    pub available_runtime_us: u64,
    pub consumed_runtime_us: u64,
    pub throttled_us: u64,
    pub utilization_percent_milli: u64,
    pub mean_queue_delay_us: u64,
    pub p50_latency_us: u64,
    pub p95_latency_us: u64,
    pub p99_latency_us: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Job {
    arrival: u64,
    remaining: u64,
    first_run: Option<u64>,
    finish: Option<u64>,
    order: usize,
}

pub fn simulate(config: &Config, workload: &Workload) -> Result<Metrics, String> {
    config.validate()?;
    let mut jobs: Vec<Job> = workload.tasks.iter().enumerate().map(|(order, task)| {
        Job { arrival: task.arrival_us, remaining: task.cpu_demand_us, first_run: None, finish: None, order }
    }).collect();
    if jobs.iter().any(|job| job.remaining == 0) {
        return Err("task CPU demands must be positive".into());
    }
    jobs.sort_by_key(|job| (job.arrival, job.order));
    let mut now = 0_u64;
    let mut next_arrival = 0_usize;
    let mut queue: Vec<usize> = Vec::new();
    let mut quota_remaining = config.quota_us;
    let mut burst_bank = config.burst_us;
    let mut burst_issued = 0_u64;
    let mut consumed = 0_u64;
    let mut throttled = 0_u64;
    let mut available = config.quota_us.min(config.horizon_us).saturating_add(config.burst_us);

    while now < config.horizon_us {
        while next_arrival < jobs.len() && jobs[next_arrival].arrival <= now {
            queue.push(next_arrival);
            next_arrival += 1;
        }
        if queue.is_empty() {
            let next_period = now.saturating_add(config.period_us - (now % config.period_us));
            let next_arrival_time = jobs.get(next_arrival).map_or(config.horizon_us, |job| job.arrival.min(config.horizon_us));
            let next = next_period.min(next_arrival_time).min(config.horizon_us);
            now = next.max(now.saturating_add(1).min(config.horizon_us));
            continue;
        }
        if quota_remaining == 0 {
            if burst_bank > 0 {
                let idx = select_job(&queue, &jobs, config.policy);
                let period_remaining = config.period_us - (now % config.period_us);
                let run = jobs[idx].remaining.min(burst_bank).min(period_remaining).min(config.horizon_us - now);
                run_job(idx, run, &mut jobs, &mut queue, &mut now, &mut consumed);
                burst_bank -= run;
            } else {
                let until_period = config.period_us - (now % config.period_us);
                let until_arrival = jobs.get(next_arrival).map_or(u64::MAX, |job| job.arrival.saturating_sub(now));
                let wait = until_period.min(until_arrival).min(config.horizon_us - now);
                throttled += wait;
                now += wait;
            }
        } else {
            let idx = select_job(&queue, &jobs, config.policy);
            let period_remaining = config.period_us - (now % config.period_us);
            let until_arrival = jobs.get(next_arrival).map_or(u64::MAX, |job| job.arrival.saturating_sub(now));
            let run = jobs[idx].remaining.min(quota_remaining).min(period_remaining).min(until_arrival.max(1)).min(config.horizon_us - now);
            run_job(idx, run, &mut jobs, &mut queue, &mut now, &mut consumed);
            quota_remaining -= run;
        }
        if now < config.horizon_us && now > 0 && now.is_multiple_of(config.period_us) {
            let credit = quota_remaining;
            let previous_bank = burst_bank;
            burst_bank = burst_bank.saturating_add(credit).min(config.burst_us);
            burst_issued = burst_issued.saturating_add(burst_bank - previous_bank);
            available = available.saturating_add(config.quota_us.min(config.horizon_us - now));
            quota_remaining = config.quota_us;
        }
    }
    let mut latencies = Vec::new();
    let mut queue_total = 0_u64;
    let mut completed_cpu = 0_u64;
    for job in &jobs {
        if let Some(finish) = job.finish {
            let first = job.first_run.unwrap_or(job.arrival);
            queue_total += first.saturating_sub(job.arrival);
            latencies.push(finish.saturating_sub(job.arrival));
            completed_cpu += workload.tasks[job.order].cpu_demand_us;
        }
    }
    latencies.sort_unstable();
    let completed = latencies.len();
    Ok(Metrics {
        completed_tasks: completed,
        incomplete_tasks: jobs.len() - completed,
        completed_cpu_us: completed_cpu,
        available_runtime_us: available.saturating_add(burst_issued),
        consumed_runtime_us: consumed,
        throttled_us: throttled,
        utilization_percent_milli: consumed.saturating_mul(100_000).checked_div(available).unwrap_or(0),
        mean_queue_delay_us: if completed == 0 { 0 } else { queue_total / completed as u64 },
        p50_latency_us: percentile(&latencies, 50),
        p95_latency_us: percentile(&latencies, 95),
        p99_latency_us: percentile(&latencies, 99),
    })
}

fn select_job(queue: &[usize], jobs: &[Job], policy: SchedulingPolicy) -> usize {
    let position = queue.iter().enumerate().min_by(|(_, left), (_, right)| {
        let order = match policy {
            SchedulingPolicy::Fifo => jobs[**left].order.cmp(&jobs[**right].order),
            SchedulingPolicy::ShortestJobFirst => jobs[**left].remaining.cmp(&jobs[**right].remaining).then_with(|| jobs[**left].order.cmp(&jobs[**right].order)),
        };
        order.then(Ordering::Equal)
    }).map_or(0, |(position, _)| position);
    queue[position]
}

fn run_job(index: usize, run: u64, jobs: &mut [Job], queue: &mut Vec<usize>, now: &mut u64, consumed: &mut u64) {
    if run == 0 { return; }
    let job = &mut jobs[index];
    job.first_run.get_or_insert(*now);
    job.remaining -= run;
    *now += run;
    *consumed += run;
    if job.remaining == 0 {
        job.finish = Some(*now);
        queue.retain(|queued| *queued != index);
    }
}

fn percentile(values: &[u64], percentile: usize) -> u64 {
    if values.is_empty() { return 0; }
    let index = values.len().saturating_mul(percentile).div_ceil(100).saturating_sub(1);
    values[index.min(values.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeded_replay_is_stable_and_tighter_quota_reduces_runtime() {
        let workload = Workload::seeded(100, 10_000, 500, 2_000, 42).unwrap();
        let config = |quota| Config { quota_us: quota, period_us: 10_000, burst_us: 0, horizon_us: 100_000, policy: SchedulingPolicy::Fifo };
        let baseline = simulate(&config(5_000), &workload).unwrap();
        assert_eq!(baseline, simulate(&config(5_000), &workload).unwrap());
        let tighter = simulate(&config(2_000), &workload).unwrap();
        assert!(tighter.available_runtime_us <= baseline.available_runtime_us);
    }

    #[test]
    fn throttling_replenishes_on_boundary_and_completes_job() {
        let workload = Workload { seed: 1, tasks: vec![Task { arrival_us: 0, cpu_demand_us: 15 }] };
        let config = Config { quota_us: 10, period_us: 20, burst_us: 0, horizon_us: 40, policy: SchedulingPolicy::Fifo };
        let metrics = simulate(&config, &workload).unwrap();
        assert_eq!(metrics.completed_tasks, 1);
        assert_eq!(metrics.completed_cpu_us, 15);
        assert_eq!(metrics.throttled_us, 10);
    }
}
