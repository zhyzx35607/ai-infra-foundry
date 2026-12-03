//! Deterministic, single-CPU discrete-event model of periodic CPU bandwidth.
//!
//! Each task becomes runnable at its arrival time. At each dispatch the scheduler
//! runs the selected task until it completes or the next arrival, period boundary,
//! budget exhaustion, or simulation horizon. Unused quota moves into a bounded
//! burst bank at period boundaries; burst therefore reuses previously granted
//! runtime rather than creating additional CPU time.

/// Scheduling choice made whenever the runnable set changes or runtime is spent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchedulingPolicy {
    /// Run runnable tasks in arrival order, preserving input order for ties.
    Fifo,
    /// Preemptive shortest remaining processing time, with arrival order as a tie-break.
    ShortestJobFirst,
}

/// One CPU-bound task in a deterministic workload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// Time when the task becomes runnable, in microseconds from simulation start.
    pub arrival_us: u64,
    /// Total single-CPU runtime needed to complete the task.
    pub cpu_demand_us: u64,
}

/// A fixed task sequence, optionally generated from a reproducible seed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workload {
    pub tasks: Vec<Task>,
    pub seed: u64,
}

impl Workload {
    /// Generate tasks with uniform deterministic arrivals and CPU demands.
    ///
    /// Arrivals are in `[0, interval_us)` and demands are inclusive of both
    /// endpoints. Rejection sampling avoids modulo bias for the chosen ranges.
    pub fn seeded(
        task_count: usize,
        interval_us: u64,
        min_demand_us: u64,
        max_demand_us: u64,
        seed: u64,
    ) -> Result<Self, String> {
        if interval_us == 0 || min_demand_us == 0 || min_demand_us > max_demand_us {
            return Err("interval and demands must be positive, with min <= max".into());
        }
        let demand_width = u128::from(max_demand_us - min_demand_us) + 1;
        let mut rng = seed;
        let mut tasks = Vec::with_capacity(task_count);
        for _ in 0..task_count {
            let arrival = random_below(&mut rng, u128::from(interval_us)) as u64;
            let demand_offset = random_below(&mut rng, demand_width) as u64;
            tasks.push(Task {
                arrival_us: arrival,
                cpu_demand_us: min_demand_us + demand_offset,
            });
        }
        tasks.sort_by_key(|task| task.arrival_us);
        Ok(Self { tasks, seed })
    }
}

fn random_below(state: &mut u64, bound: u128) -> u128 {
    debug_assert!(bound > 0 && bound <= u128::from(u64::MAX));
    let bound = bound as u64;
    // Values below this threshold are the incomplete prefix of the u64 range.
    let threshold = bound.wrapping_neg() % bound;
    loop {
        let value = next_random(state);
        if value >= threshold {
            return u128::from(value % bound);
        }
    }
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

/// Inputs for a single quota configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Runtime granted per period. A single CPU cannot consume more than a period.
    pub quota_us: u64,
    pub period_us: u64,
    /// Maximum accumulated unused quota carried into future periods.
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

    fn effective_quota_us(&self) -> u64 {
        self.quota_us.min(self.period_us)
    }
}

/// Aggregate outcomes for one replay.
///
/// `available_runtime_us` counts quota grants, clipped to the single CPU's
/// capacity and the horizon. Burst credit is recycled quota, so it is not
/// counted again. `utilization_percent_milli` is consumed runtime divided by
/// those grants (100_000 means 100%). Queue delay is measured from arrival to
/// first execution and averaged over completed tasks. Latency percentiles use
/// nearest-rank over completed arrival-to-finish times. Throttling counts only
/// intervals with runnable work and no quota or burst runtime available.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub completed_tasks: usize,
    pub incomplete_tasks: usize,
    /// CPU time belonging to tasks that finished by the horizon.
    pub completed_cpu_us: u64,
    /// Total per-period quota grants, clipped to one CPU and the horizon.
    pub available_runtime_us: u64,
    /// Sum of quota and burst runtime consumed.
    pub consumed_runtime_us: u64,
    pub quota_runtime_consumed_us: u64,
    pub burst_runtime_consumed_us: u64,
    /// Runtime moved from unused quota into the burst bank at period boundaries.
    pub burst_credits_added_us: u64,
    /// Burst credit still banked at the end (unused quota in the final period is not credited).
    pub burst_bank_remaining_us: u64,
    pub throttled_us: u64,
    /// Consumed / granted quota in thousandths of a percent (100_000 = 100%).
    pub utilization_percent_milli: u64,
    /// Mean arrival-to-first-run delay, over completed tasks only.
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
    input_order: usize,
}

/// Simulate a workload using explicit arrival, replenishment, run, and throttle events.
pub fn simulate(config: &Config, workload: &Workload) -> Result<Metrics, String> {
    config.validate()?;
    let mut jobs: Vec<Job> = workload
        .tasks
        .iter()
        .enumerate()
        .map(|(input_order, task)| Job {
            arrival: task.arrival_us,
            remaining: task.cpu_demand_us,
            first_run: None,
            finish: None,
            input_order,
        })
        .collect();
    if jobs.iter().any(|job| job.remaining == 0) {
        return Err("task CPU demands must be positive".into());
    }
    jobs.sort_by_key(|job| (job.arrival, job.input_order));

    let mut now = 0_u64;
    let mut next_arrival = 0_usize;
    let mut next_boundary = config.period_us;
    let mut queue = Vec::new();
    let mut quota_remaining = config.effective_quota_us().min(config.horizon_us);
    let mut burst_bank = 0_u64;
    let mut burst_credits_added = 0_u64;
    let mut quota_consumed = 0_u64;
    let mut burst_consumed = 0_u64;
    let mut available = quota_remaining;
    let mut throttled = 0_u64;

    while now < config.horizon_us {
        // A wakeup at the same timestamp as a replenishment is made runnable
        // before dispatch; both events are resolved before any time advances.
        while next_arrival < jobs.len() && jobs[next_arrival].arrival <= now {
            queue.push(next_arrival);
            next_arrival += 1;
        }

        if now == next_boundary {
            let newly_credited = config
                .burst_us
                .saturating_sub(burst_bank)
                .min(quota_remaining);
            burst_bank += newly_credited;
            burst_credits_added = burst_credits_added.saturating_add(newly_credited);
            quota_remaining = config.effective_quota_us().min(config.horizon_us - now);
            available = available.saturating_add(quota_remaining);
            next_boundary = next_boundary.saturating_add(config.period_us);
        }

        if queue.is_empty() {
            // Idle time still advances period events, allowing unused quota to
            // accrue as burst credit before a later task wakes up.
            let next_wakeup = jobs
                .get(next_arrival)
                .map_or(config.horizon_us, |job| job.arrival.min(config.horizon_us));
            now = next_wakeup.min(next_boundary).min(config.horizon_us);
            continue;
        }

        let runtime_budget = u128::from(quota_remaining) + u128::from(burst_bank);
        if runtime_budget == 0 {
            // The whole runnable set is throttled until the next replenishment.
            let wait = next_boundary.min(config.horizon_us) - now;
            throttled = throttled.saturating_add(wait);
            now += wait;
            continue;
        }

        let job_index = select_job(&queue, &jobs, config.policy);
        let next_task_arrival = jobs
            .get(next_arrival)
            .map_or(u64::MAX, |job| job.arrival.saturating_sub(now));
        let until_boundary = next_boundary.min(config.horizon_us) - now;
        let run = u128::from(jobs[job_index].remaining)
            .min(runtime_budget)
            .min(u128::from(next_task_arrival))
            .min(u128::from(until_boundary))
            .min(u128::from(config.horizon_us - now)) as u64;

        // A job always runs for a positive interval: arrivals at `now` were
        // drained above, and replenishment events at `now` were applied.
        debug_assert!(run > 0);
        let from_quota = run.min(quota_remaining);
        let from_burst = run - from_quota;
        quota_remaining -= from_quota;
        burst_bank -= from_burst;
        quota_consumed = quota_consumed.saturating_add(from_quota);
        burst_consumed = burst_consumed.saturating_add(from_burst);
        run_job(job_index, run, &mut jobs, &mut queue, &mut now);
    }

    let mut latencies = Vec::new();
    let mut queue_total = 0_u128;
    let mut completed_cpu = 0_u64;
    for job in &jobs {
        if let Some(finish) = job.finish {
            let first = job.first_run.unwrap_or(job.arrival);
            queue_total += u128::from(first.saturating_sub(job.arrival));
            latencies.push(finish.saturating_sub(job.arrival));
            completed_cpu =
                completed_cpu.saturating_add(workload.tasks[job.input_order].cpu_demand_us);
        }
    }
    latencies.sort_unstable();
    let completed = latencies.len();
    let consumed = quota_consumed.saturating_add(burst_consumed);
    let utilization = if available == 0 {
        0
    } else {
        ((u128::from(consumed) * 100_000) / u128::from(available)).min(u128::from(u64::MAX)) as u64
    };

    Ok(Metrics {
        completed_tasks: completed,
        incomplete_tasks: jobs.len() - completed,
        completed_cpu_us: completed_cpu,
        available_runtime_us: available,
        consumed_runtime_us: consumed,
        quota_runtime_consumed_us: quota_consumed,
        burst_runtime_consumed_us: burst_consumed,
        burst_credits_added_us: burst_credits_added,
        burst_bank_remaining_us: burst_bank,
        throttled_us: throttled,
        utilization_percent_milli: utilization,
        mean_queue_delay_us: if completed == 0 {
            0
        } else {
            (queue_total / completed as u128) as u64
        },
        p50_latency_us: percentile(&latencies, 50),
        p95_latency_us: percentile(&latencies, 95),
        p99_latency_us: percentile(&latencies, 99),
    })
}

fn select_job(queue: &[usize], jobs: &[Job], policy: SchedulingPolicy) -> usize {
    match policy {
        SchedulingPolicy::Fifo => queue[0],
        SchedulingPolicy::ShortestJobFirst => queue
            .iter()
            .copied()
            .min_by_key(|index| {
                (
                    jobs[*index].remaining,
                    jobs[*index].arrival,
                    jobs[*index].input_order,
                )
            })
            .unwrap_or(queue[0]),
    }
}

fn run_job(index: usize, run: u64, jobs: &mut [Job], queue: &mut Vec<usize>, now: &mut u64) {
    let job = &mut jobs[index];
    job.first_run.get_or_insert(*now);
    job.remaining -= run;
    *now += run;
    if job.remaining == 0 {
        job.finish = Some(*now);
        queue.retain(|queued| *queued != index);
    }
}

fn percentile(values: &[u64], percentile: usize) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let rank = values.len().saturating_mul(percentile).div_ceil(100);
    values[rank.saturating_sub(1).min(values.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(quota_us: u64, period_us: u64, burst_us: u64, horizon_us: u64) -> Config {
        Config {
            quota_us,
            period_us,
            burst_us,
            horizon_us,
            policy: SchedulingPolicy::Fifo,
        }
    }

    fn workload(tasks: &[(u64, u64)]) -> Workload {
        Workload {
            seed: 0,
            tasks: tasks
                .iter()
                .map(|(arrival_us, cpu_demand_us)| Task {
                    arrival_us: *arrival_us,
                    cpu_demand_us: *cpu_demand_us,
                })
                .collect(),
        }
    }

    #[test]
    fn seeded_replay_is_stable_and_tighter_quota_cannot_add_runtime() {
        let workload = Workload::seeded(100, 10_000, 500, 2_000, 42).unwrap();
        let baseline = simulate(&config(5_000, 10_000, 500, 100_000), &workload).unwrap();
        assert_eq!(
            baseline,
            simulate(&config(5_000, 10_000, 500, 100_000), &workload).unwrap()
        );
        let tighter = simulate(&config(2_000, 10_000, 500, 100_000), &workload).unwrap();
        assert!(tighter.available_runtime_us <= baseline.available_runtime_us);
    }

    #[test]
    fn quota_replenishes_after_idle_periods_and_accounts_for_unused_runtime() {
        let metrics = simulate(&config(10, 20, 0, 40), &workload(&[(0, 3), (25, 8)])).unwrap();
        assert_eq!(metrics.completed_tasks, 2);
        assert_eq!(metrics.consumed_runtime_us, 11);
        assert_eq!(metrics.throttled_us, 0);
        assert_eq!(metrics.available_runtime_us, 20);
    }

    #[test]
    fn burst_reuses_unused_quota_and_starts_empty() {
        let metrics = simulate(&config(10, 20, 10, 40), &workload(&[(0, 3), (20, 15)])).unwrap();
        assert_eq!(metrics.completed_tasks, 2);
        assert_eq!(metrics.completed_cpu_us, 18);
        assert_eq!(metrics.quota_runtime_consumed_us, 13);
        assert_eq!(metrics.burst_runtime_consumed_us, 5);
        assert_eq!(metrics.burst_credits_added_us, 7);
        assert_eq!(metrics.consumed_runtime_us, 18);
        assert_eq!(metrics.throttled_us, 0);
        assert_eq!(metrics.available_runtime_us, 20);
    }

    #[test]
    fn runnable_tasks_are_throttled_until_the_next_period() {
        let metrics = simulate(&config(10, 20, 0, 40), &workload(&[(0, 15)])).unwrap();
        assert_eq!(metrics.completed_tasks, 1);
        assert_eq!(metrics.completed_cpu_us, 15);
        assert_eq!(metrics.throttled_us, 10);
    }

    #[test]
    fn idle_workload_still_reports_quota_grants_and_boundary_burst() {
        let metrics = simulate(&config(10, 20, 15, 45), &workload(&[])).unwrap();
        assert_eq!(metrics.available_runtime_us, 25);
        assert_eq!(metrics.burst_credits_added_us, 15);
        assert_eq!(metrics.burst_bank_remaining_us, 15);
        assert_eq!(metrics.consumed_runtime_us, 0);
    }

    #[test]
    fn horizon_and_arrival_boundaries_do_not_create_extra_runtime() {
        let metrics = simulate(&config(10, 20, 0, 20), &workload(&[(20, 1)])).unwrap();
        assert_eq!(metrics.completed_tasks, 0);
        assert_eq!(metrics.incomplete_tasks, 1);
        assert_eq!(metrics.available_runtime_us, 10);
        assert_eq!(metrics.throttled_us, 0);
    }

    #[test]
    fn fifo_uses_arrival_order_even_when_input_is_unsorted() {
        let tasks = workload(&[(5, 1), (0, 2)]);
        let metrics = simulate(&config(10, 20, 0, 20), &tasks).unwrap();
        assert_eq!(metrics.mean_queue_delay_us, 0);
        assert_eq!(metrics.p50_latency_us, 1);
    }

    #[test]
    fn quota_above_single_cpu_capacity_is_capped_at_period_length() {
        let metrics = simulate(&config(30, 20, 0, 45), &workload(&[])).unwrap();
        assert_eq!(metrics.available_runtime_us, 45);
    }
}
