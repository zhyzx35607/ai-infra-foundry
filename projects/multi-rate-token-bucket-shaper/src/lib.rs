use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Global,
    Tenant,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BucketConfig {
    pub name: String,
    pub scope: Scope,
    pub rate_tokens: u64,
    #[serde(alias = "period_ns")]
    pub rate_period_ns: u64,
    pub capacity: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueuePolicy {
    Fifo,
    Deadline,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    DropNewest,
    DropOldest,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    #[serde(default)]
    pub seed: u64,
    pub queue_capacity: usize,
    pub overflow: OverflowPolicy,
    pub policy: QueuePolicy,
    pub buckets: Vec<BucketConfig>,
    #[serde(default)]
    pub workload: Option<WorkloadConfig>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkloadConfig {
    pub tenants: Vec<String>,
    pub request_count: usize,
    pub start_ns: u64,
    pub interval_ns: u64,
    #[serde(default)]
    pub jitter_ns: u64,
    pub min_cost: u64,
    pub max_cost: u64,
    #[serde(default)]
    pub deadline_slack_ns: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub tenant: String,
    #[serde(alias = "at")]
    pub arrival_ns: u64,
    pub cost: u64,
    #[serde(default)]
    #[serde(alias = "deadline")]
    pub deadline_ns: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Admitted,
    QueuedThenAdmitted,
    DroppedQueueFull,
    DroppedOverflow,
    DroppedDeadline,
    DroppedRateLimit,
}

#[derive(Clone, Debug, Serialize)]
pub struct RequestResult {
    pub id: String,
    pub tenant: String,
    pub arrival_ns: u64,
    pub cost: u64,
    pub decision_ns: Option<u64>,
    pub decision: Decision,
    pub queue_delay_ns: Option<u64>,
    pub limiting_buckets: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BucketUsage {
    pub name: String,
    pub tenant: Option<String>,
    pub consumed_tokens: u64,
    pub capacity: u64,
    pub utilization: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub requests: usize,
    pub admitted: usize,
    pub dropped: usize,
    pub throughput_tokens: u64,
    pub queue_delay_p50_ns: u64,
    pub queue_delay_p95_ns: u64,
    pub queue_delay_p99_ns: u64,
    pub jain_fairness: f64,
    pub per_tenant_admitted: BTreeMap<String, u64>,
    pub buckets: Vec<BucketUsage>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SimulationResult {
    pub seed: u64,
    pub summary: Summary,
    pub results: Vec<RequestResult>,
}

pub fn generate_requests(seed: u64, workload: &WorkloadConfig) -> Result<Vec<Request>, String> {
    if workload.request_count > 0 && workload.tenants.is_empty() {
        return Err("generated workload requires at least one tenant".into());
    }
    if workload.min_cost == 0 || workload.max_cost < workload.min_cost {
        return Err("generated workload requires 0 < min_cost <= max_cost".into());
    }
    let mut state = seed;
    let cost_span = workload.max_cost - workload.min_cost + 1;
    let mut requests = Vec::with_capacity(workload.request_count);
    for index in 0..workload.request_count {
        let index = u64::try_from(index).map_err(|_| "request_count exceeds supported range")?;
        let scheduled = workload
            .interval_ns
            .checked_mul(index)
            .and_then(|offset| workload.start_ns.checked_add(offset))
            .ok_or("generated arrival time overflows nanoseconds")?;
        let jitter = if workload.jitter_ns == 0 {
            0
        } else {
            (u128::from(next_random(&mut state)) % (u128::from(workload.jitter_ns) + 1)) as u64
        };
        let arrival_ns = scheduled
            .checked_add(jitter)
            .ok_or("generated arrival time overflows nanoseconds")?;
        let tenant_index = (next_random(&mut state) % workload.tenants.len() as u64) as usize;
        let cost = workload.min_cost + next_random(&mut state) % cost_span;
        let deadline_ns = workload
            .deadline_slack_ns
            .map(|slack| {
                arrival_ns
                    .checked_add(slack)
                    .ok_or("generated deadline overflows nanoseconds")
            })
            .transpose()?;
        requests.push(Request {
            id: format!("generated-{index:08}"),
            tenant: workload.tenants[tenant_index].clone(),
            arrival_ns,
            cost,
            deadline_ns,
        });
    }
    Ok(requests)
}

fn next_random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputRecord {
    Config(Config),
    Request(Request),
}

#[derive(Clone, Debug)]
struct Bucket {
    config: BucketConfig,
    tenant: Option<String>,
    tokens: u64,
    last_ns: u64,
    remainder: u128,
    consumed: u64,
}

impl Bucket {
    fn new(config: BucketConfig, tenant: Option<String>) -> Result<Self, String> {
        if config.rate_period_ns == 0 || config.capacity == 0 {
            return Err(format!(
                "bucket {} requires positive period and capacity",
                config.name
            ));
        }
        Ok(Self {
            tokens: config.capacity,
            last_ns: 0,
            remainder: 0,
            consumed: 0,
            config,
            tenant,
        })
    }

    fn refill(&mut self, now: u64) {
        if now <= self.last_ns {
            return;
        }
        let elapsed = u128::from(now - self.last_ns);
        let denominator = u128::from(self.config.rate_period_ns);
        let numerator = elapsed
            .saturating_mul(u128::from(self.config.rate_tokens))
            .saturating_add(self.remainder);
        let added = numerator / denominator;
        self.remainder = numerator % denominator;
        self.tokens = self
            .tokens
            .saturating_add(added.min(u128::from(u64::MAX)) as u64)
            .min(self.config.capacity);
        if self.tokens == self.config.capacity {
            self.remainder = 0;
        }
        self.last_ns = now;
    }
}

#[derive(Clone, Debug)]
struct Pending {
    index: usize,
    request: Request,
}

pub fn simulate(config: Config, mut requests: Vec<Request>) -> Result<SimulationResult, String> {
    validate_config(&config)?;
    let mut request_ids = BTreeSet::new();
    for request in &requests {
        if !request_ids.insert(request.id.as_str()) {
            return Err(format!("duplicate request id {}", request.id));
        }
    }
    requests.sort_by_key(|request| request.arrival_ns);
    let mut buckets = Vec::new();
    for definition in &config.buckets {
        if matches!(definition.scope, Scope::Global) {
            buckets.push(Bucket::new(definition.clone(), None)?);
        }
    }
    let mut results: Vec<Option<RequestResult>> = vec![None; requests.len()];
    let mut queue = VecDeque::<Pending>::new();
    let mut next_request = 0usize;
    let mut now = 0u64;

    while next_request < requests.len() || !queue.is_empty() {
        let next_arrival = requests.get(next_request).map(|r| r.arrival_ns);
        let next_service = next_service_time(&queue, &config, &buckets, now);
        let next_deadline = queue.iter().filter_map(|p| p.request.deadline_ns).min();
        if let Some(arrival) = next_arrival {
            if arrival > now {
                let event = [Some(arrival), next_service, next_deadline]
                    .into_iter()
                    .flatten()
                    .filter(|t| *t > now)
                    .min();
                if let Some(event) = event {
                    now = event;
                }
            }
        } else if let Some(event) = [next_service, next_deadline]
            .into_iter()
            .flatten()
            .filter(|t| *t > now)
            .min()
        {
            now = event;
        }

        expire_deadlines(&mut queue, now, &mut results);
        drain_queue(&mut queue, now, &config, &mut buckets, &mut results)?;

        while next_request < requests.len() && requests[next_request].arrival_ns <= now {
            let index = next_request;
            let request = requests[index].clone();
            next_request += 1;
            if request.cost == 0 {
                return Err(format!("request {} has zero cost", request.id));
            }
            if request
                .deadline_ns
                .is_some_and(|deadline| deadline < request.arrival_ns)
            {
                results[index] = Some(result_for(
                    &request,
                    None,
                    Decision::DroppedDeadline,
                    None,
                    Vec::new(),
                ));
                continue;
            }
            if !request_fits_buckets(&request, &config) {
                results[index] = Some(result_for(
                    &request,
                    Some(now),
                    Decision::DroppedRateLimit,
                    None,
                    applicable_bucket_names(&request, &config),
                ));
                continue;
            }
            if queue.is_empty() {
                let limiting = attempt(&request, now, &config, &mut buckets)?;
                if limiting.is_empty() {
                    results[index] = Some(result_for(
                        &request,
                        Some(now),
                        Decision::Admitted,
                        Some(0),
                        Vec::new(),
                    ));
                    continue;
                }
                if config.queue_capacity == 0 {
                    results[index] = Some(result_for(
                        &request,
                        Some(now),
                        Decision::DroppedRateLimit,
                        None,
                        limiting,
                    ));
                    continue;
                }
            }
            enqueue(
                Pending {
                    index,
                    request: request.clone(),
                },
                &mut queue,
                &config,
                &mut results,
            );
            drain_queue(&mut queue, now, &config, &mut buckets, &mut results)?;
        }

        if now == u64::MAX && next_request == requests.len() {
            for pending in queue.drain(..) {
                results[pending.index] = Some(result_for(
                    &pending.request,
                    Some(now),
                    Decision::DroppedRateLimit,
                    None,
                    Vec::new(),
                ));
            }
        }
    }

    let results: Vec<RequestResult> = results
        .into_iter()
        .enumerate()
        .map(|(index, result)| {
            result.unwrap_or_else(|| {
                result_for(
                    &requests[index],
                    None,
                    Decision::DroppedRateLimit,
                    None,
                    Vec::new(),
                )
            })
        })
        .collect();
    Ok(build_result(config.seed, results, buckets))
}

fn request_fits_buckets(request: &Request, config: &Config) -> bool {
    config
        .buckets
        .iter()
        .all(|bucket| bucket.capacity >= request.cost)
}

fn applicable_bucket_names(request: &Request, config: &Config) -> Vec<String> {
    config
        .buckets
        .iter()
        .map(|bucket| match bucket.scope {
            Scope::Global => bucket.name.clone(),
            Scope::Tenant => format!("{}@{}", bucket.name, request.tenant),
        })
        .collect()
}

fn validate_config(config: &Config) -> Result<(), String> {
    if config.buckets.is_empty() {
        return Err("at least one bucket is required".into());
    }
    let mut global = 0usize;
    for bucket in &config.buckets {
        if bucket.rate_tokens == 0 || bucket.rate_period_ns == 0 || bucket.capacity == 0 {
            return Err(format!(
                "bucket {} requires positive rate, period, and capacity",
                bucket.name
            ));
        }
        if matches!(bucket.scope, Scope::Global) {
            global += 1;
        }
    }
    if global == 0 {
        return Err("at least one global bucket is required".into());
    }
    Ok(())
}

fn bucket_indices(
    request: &Request,
    buckets: &[Bucket],
    config: &Config,
) -> Result<Vec<usize>, String> {
    let mut indices = Vec::new();
    for (index, bucket) in buckets.iter().enumerate() {
        if bucket.tenant.is_none() || bucket.tenant.as_deref() == Some(request.tenant.as_str()) {
            indices.push(index);
        }
    }
    for definition in config
        .buckets
        .iter()
        .filter(|b| matches!(b.scope, Scope::Tenant))
    {
        if !buckets.iter().any(|bucket| {
            bucket.tenant.as_deref() == Some(request.tenant.as_str())
                && bucket.config.name == definition.name
        }) {
            let bucket = Bucket::new(definition.clone(), Some(request.tenant.clone()))?;
            let index = buckets.len();
            // Bucket creation is deferred to the mutable admission path.
            indices.push(index);
            let _ = bucket;
        }
    }
    Ok(indices)
}

fn attempt(
    request: &Request,
    now: u64,
    config: &Config,
    buckets: &mut Vec<Bucket>,
) -> Result<Vec<String>, String> {
    for definition in config
        .buckets
        .iter()
        .filter(|b| matches!(b.scope, Scope::Tenant))
    {
        if !buckets.iter().any(|bucket| {
            bucket.tenant.as_deref() == Some(request.tenant.as_str())
                && bucket.config.name == definition.name
        }) {
            buckets.push(Bucket::new(
                definition.clone(),
                Some(request.tenant.clone()),
            )?);
        }
    }
    let indices = bucket_indices(request, buckets, config)?;
    let mut limiting = Vec::new();
    for index in indices {
        let bucket = &mut buckets[index];
        bucket.refill(now);
        if bucket.tokens < request.cost {
            limiting.push(format_bucket(bucket));
        }
    }
    if limiting.is_empty() {
        for index in bucket_indices(request, buckets, config)? {
            let bucket = &mut buckets[index];
            bucket.tokens -= request.cost;
            bucket.consumed = bucket.consumed.saturating_add(request.cost);
        }
    }
    Ok(limiting)
}

fn format_bucket(bucket: &Bucket) -> String {
    bucket.tenant.as_ref().map_or_else(
        || bucket.config.name.clone(),
        |tenant| format!("{}@{}", bucket.config.name, tenant),
    )
}

fn service_candidate(queue: &VecDeque<Pending>, config: &Config) -> Option<usize> {
    match config.policy {
        QueuePolicy::Fifo => (!queue.is_empty()).then_some(0),
        QueuePolicy::Deadline => queue
            .iter()
            .enumerate()
            .min_by_key(|(_, item)| {
                (
                    item.request.deadline_ns.unwrap_or(u64::MAX),
                    item.request.arrival_ns,
                    item.index,
                )
            })
            .map(|(index, _)| index),
    }
}

fn next_service_time(
    queue: &VecDeque<Pending>,
    config: &Config,
    buckets: &[Bucket],
    now: u64,
) -> Option<u64> {
    let index = service_candidate(queue, config)?;
    let pending = &queue[index];
    let mut ready = now;
    for bucket in buckets.iter().filter(|b| {
        b.tenant.is_none() || b.tenant.as_deref() == Some(pending.request.tenant.as_str())
    }) {
        if bucket.tokens >= pending.request.cost {
            continue;
        }
        let missing = pending.request.cost - bucket.tokens;
        let numerator = u128::from(missing)
            .saturating_mul(u128::from(bucket.config.rate_period_ns))
            .saturating_sub(bucket.remainder);
        let denominator = u128::from(bucket.config.rate_tokens);
        let delta = numerator.saturating_add(denominator - 1) / denominator;
        ready = ready.max(now.saturating_add(delta.min(u128::from(u64::MAX)) as u64));
    }
    // Include per-tenant buckets that are lazily initialized at full capacity.
    for definition in config
        .buckets
        .iter()
        .filter(|b| matches!(b.scope, Scope::Tenant))
    {
        let exists = buckets.iter().any(|b| {
            b.tenant.as_deref() == Some(pending.request.tenant.as_str())
                && b.config.name == definition.name
        });
        if !exists && definition.capacity < pending.request.cost {
            return None;
        }
    }
    Some(ready)
}

fn enqueue(
    pending: Pending,
    queue: &mut VecDeque<Pending>,
    config: &Config,
    results: &mut [Option<RequestResult>],
) {
    if queue.len() >= config.queue_capacity {
        match config.overflow {
            OverflowPolicy::DropNewest => {
                results[pending.index] = Some(result_for(
                    &pending.request,
                    Some(pending.request.arrival_ns),
                    Decision::DroppedQueueFull,
                    None,
                    Vec::new(),
                ));
                return;
            }
            OverflowPolicy::DropOldest => {
                if let Some(dropped) = queue.pop_front() {
                    results[dropped.index] = Some(result_for(
                        &dropped.request,
                        Some(pending.request.arrival_ns),
                        Decision::DroppedOverflow,
                        None,
                        Vec::new(),
                    ));
                }
            }
        }
    }
    queue.push_back(pending);
}

fn expire_deadlines(
    queue: &mut VecDeque<Pending>,
    now: u64,
    results: &mut [Option<RequestResult>],
) {
    let mut retained = VecDeque::new();
    while let Some(pending) = queue.pop_front() {
        if pending
            .request
            .deadline_ns
            .is_some_and(|deadline| deadline < now)
        {
            results[pending.index] = Some(result_for(
                &pending.request,
                Some(now),
                Decision::DroppedDeadline,
                None,
                Vec::new(),
            ));
        } else {
            retained.push_back(pending);
        }
    }
    *queue = retained;
}

fn drain_queue(
    queue: &mut VecDeque<Pending>,
    now: u64,
    config: &Config,
    buckets: &mut Vec<Bucket>,
    results: &mut [Option<RequestResult>],
) -> Result<(), String> {
    while let Some(index) = service_candidate(queue, config) {
        let pending = queue.remove(index).expect("candidate index is in queue");
        let limiting = attempt(&pending.request, now, config, buckets)?;
        if limiting.is_empty() {
            results[pending.index] = Some(result_for(
                &pending.request,
                Some(now),
                Decision::QueuedThenAdmitted,
                Some(now - pending.request.arrival_ns),
                Vec::new(),
            ));
        } else {
            queue.insert(index, pending);
            break;
        }
    }
    Ok(())
}

fn result_for(
    request: &Request,
    decision_ns: Option<u64>,
    decision: Decision,
    queue_delay_ns: Option<u64>,
    limiting_buckets: Vec<String>,
) -> RequestResult {
    RequestResult {
        id: request.id.clone(),
        tenant: request.tenant.clone(),
        arrival_ns: request.arrival_ns,
        cost: request.cost,
        decision_ns,
        decision,
        queue_delay_ns,
        limiting_buckets,
    }
}

fn build_result(seed: u64, results: Vec<RequestResult>, buckets: Vec<Bucket>) -> SimulationResult {
    let admitted_results: Vec<&RequestResult> = results
        .iter()
        .filter(|r| {
            matches!(
                r.decision,
                Decision::Admitted | Decision::QueuedThenAdmitted
            )
        })
        .collect();
    let mut delays: Vec<u64> = admitted_results
        .iter()
        .filter_map(|r| r.queue_delay_ns)
        .collect();
    delays.sort_unstable();
    let quantile = |p: usize| {
        if delays.is_empty() {
            0
        } else {
            delays[((delays.len() - 1) * p).div_ceil(100)]
        }
    };
    let mut per_tenant_admitted = BTreeMap::<String, u64>::new();
    for result in &results {
        per_tenant_admitted
            .entry(result.tenant.clone())
            .or_default();
    }
    let mut throughput_tokens = 0u64;
    for result in &admitted_results {
        *per_tenant_admitted
            .entry(result.tenant.clone())
            .or_default() += 1;
        throughput_tokens = throughput_tokens.saturating_add(result.cost);
    }
    let counts: Vec<f64> = per_tenant_admitted
        .values()
        .map(|count| *count as f64)
        .collect();
    let sum: f64 = counts.iter().sum();
    let squares: f64 = counts.iter().map(|count| count * count).sum();
    let fairness = if squares == 0.0 {
        1.0
    } else {
        sum * sum / (counts.len() as f64 * squares)
    };
    let bucket_usage = buckets
        .into_iter()
        .map(|bucket| {
            let available = bucket.consumed.saturating_add(bucket.tokens);
            let utilization = if available == 0 {
                0.0
            } else {
                bucket.consumed as f64 / available as f64
            };
            BucketUsage {
                name: bucket.config.name,
                tenant: bucket.tenant,
                consumed_tokens: bucket.consumed,
                capacity: bucket.config.capacity,
                utilization,
            }
        })
        .collect();
    let admitted = admitted_results.len();
    let dropped = results.len() - admitted;
    SimulationResult {
        seed,
        summary: Summary {
            requests: results.len(),
            admitted,
            dropped,
            throughput_tokens,
            queue_delay_p50_ns: quantile(50),
            queue_delay_p95_ns: quantile(95),
            queue_delay_p99_ns: quantile(99),
            jain_fairness: fairness,
            per_tenant_admitted,
            buckets: bucket_usage,
        },
        results,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(queue_capacity: usize) -> Config {
        Config {
            seed: 7,
            queue_capacity,
            overflow: OverflowPolicy::DropNewest,
            policy: QueuePolicy::Fifo,
            buckets: vec![BucketConfig {
                name: "global".into(),
                scope: Scope::Global,
                rate_tokens: 1,
                rate_period_ns: 10,
                capacity: 1,
            }],
            workload: None,
        }
    }

    fn req(id: &str, at: u64) -> Request {
        Request {
            id: id.into(),
            tenant: "a".into(),
            arrival_ns: at,
            cost: 1,
            deadline_ns: None,
        }
    }

    #[test]
    fn burst_is_capped_and_queue_drains_on_refill() {
        let result = simulate(config(2), vec![req("a", 0), req("b", 0), req("c", 0)]).unwrap();
        assert_eq!(result.summary.admitted, 3);
        assert_eq!(result.results[0].decision, Decision::Admitted);
        assert_eq!(result.results[1].decision_ns, Some(10));
        assert_eq!(result.results[2].decision_ns, Some(20));
    }

    #[test]
    fn nested_buckets_constrain_admission() {
        let mut config = config(0);
        config.buckets.push(BucketConfig {
            name: "tenant".into(),
            scope: Scope::Tenant,
            rate_tokens: 1,
            rate_period_ns: 100,
            capacity: 1,
        });
        let result = simulate(config, vec![req("a", 0), req("b", 0)]).unwrap();
        assert_eq!(result.summary.admitted, 1);
        assert!(result.results[1]
            .limiting_buckets
            .contains(&"tenant@a".to_string()));
    }

    #[test]
    fn deadline_policy_serves_earliest_deadline_and_expires_late_work() {
        let mut config = config(2);
        config.policy = QueuePolicy::Deadline;
        let mut late = req("late", 0);
        late.deadline_ns = Some(5);
        let mut early = req("early", 0);
        early.deadline_ns = Some(20);
        let result = simulate(config, vec![req("first", 0), late, early]).unwrap();
        assert_eq!(result.results[2].decision_ns, Some(10));
        assert_eq!(result.results[1].decision, Decision::DroppedDeadline);
        assert_eq!(result.results[1].decision_ns, Some(10));
    }

    #[test]
    fn overflow_policy_attributes_the_dropped_request() {
        let mut config = config(1);
        config.overflow = OverflowPolicy::DropOldest;
        let result = simulate(
            config,
            vec![req("admitted", 0), req("oldest", 0), req("newest", 0)],
        )
        .unwrap();
        assert_eq!(result.results[1].decision, Decision::DroppedOverflow);
        assert_eq!(result.results[2].decision, Decision::QueuedThenAdmitted);
        assert_eq!(result.results[2].decision_ns, Some(10));
    }

    #[test]
    fn seeded_workload_generation_is_reproducible() {
        let workload = WorkloadConfig {
            tenants: vec!["a".into(), "b".into()],
            request_count: 32,
            start_ns: 10,
            interval_ns: 100,
            jitter_ns: 25,
            min_cost: 1,
            max_cost: 3,
            deadline_slack_ns: Some(500),
        };
        let first = generate_requests(42, &workload).unwrap();
        assert_eq!(first, generate_requests(42, &workload).unwrap());
        assert_ne!(first, generate_requests(43, &workload).unwrap());
    }
}
