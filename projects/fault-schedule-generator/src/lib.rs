use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::BufRead;

pub const DEFAULT_MAX_EVENTS: usize = 1_000_000;
pub const DEFAULT_MAX_DURATION: u64 = 10_000_000;
pub const MAX_CONFIG_NODES: usize = 100_000;
const MAX_REPORTED_VIOLATIONS: usize = 100;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Node {
        node: String,
    },
    /// Links are directed: `from -> to` is distinct from `to -> from`.
    Link {
        from: String,
        to: String,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Fault {
    Delay { millis: u64 },
    Loss,
    Duplicate { copies: u32 },
    Restart,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Event {
    /// Inclusive logical-time start of this fault.
    pub start: u64,
    /// Exclusive logical-time end of this fault.
    pub end: u64,
    /// Globally unique replay sequence number. Lower values run first at a tick.
    pub order: u64,
    pub target: Target,
    pub fault: Fault,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Schedule {
    pub seed: u64,
    /// Simulation horizon. Events may end at this tick but may not extend past it.
    pub duration: u64,
    pub nodes: Vec<String>,
    pub events: Vec<Event>,
}

/// Header-first JSONL preserves the seed, horizon, and topology needed for replay.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "record", rename_all = "snake_case")]
pub enum ScheduleRecord {
    Schedule {
        seed: u64,
        duration: u64,
        nodes: Vec<String>,
    },
    Event {
        #[serde(flatten)]
        event: Event,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    PerNode,
    PerLink,
}

/// Burst sizes are sampled only when `burst_probability` selects a burst.
/// Both distributions start at size two; non-burst ticks produce one event.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BurstDistribution {
    Uniform {
        min: u32,
        max: u32,
    },
    Geometric {
        max: u32,
        continuation_probability: f64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub seed: u64,
    pub duration: u64,
    /// Hard maximum simulation horizon accepted for this configuration.
    pub max_duration: u64,
    /// Probability that an active logical tick emits at least one fault event.
    pub event_rate: f64,
    pub burst_probability: f64,
    pub burst_distribution: BurstDistribution,
    /// Message faults use this target scope. Process restarts always target nodes.
    pub scope: Scope,
    pub nodes: Vec<String>,
    #[serde(default)]
    pub fault_weights: FaultWeights,
    pub max_events: usize,
    /// Maximum configured message delay. Delay faults are sampled from 1..=this value.
    pub max_delay_millis: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FaultWeights {
    pub delay: f64,
    pub loss: f64,
    pub duplicate: f64,
    pub restart: f64,
}

impl Default for FaultWeights {
    fn default() -> Self {
        Self {
            delay: 1.0,
            loss: 1.0,
            duplicate: 1.0,
            restart: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidationLimits {
    pub max_events: usize,
    pub max_duration: u64,
}

impl Default for ValidationLimits {
    fn default() -> Self {
        Self {
            max_events: DEFAULT_MAX_EVENTS,
            max_duration: DEFAULT_MAX_DURATION,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationIssue {
    pub order: Option<u64>,
    pub message: String,
}

impl fmt::Display for ValidationIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.order {
            Some(order) => write!(f, "event order {order}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidationReport {
    pub event_count: usize,
    /// The declared simulation horizon, including trailing ticks without events.
    pub simulated_duration: u64,
    pub violations: Vec<ValidationIssue>,
    pub violations_truncated: bool,
}

impl ValidationReport {
    pub fn is_valid(&self) -> bool {
        self.violations.is_empty()
    }

    fn push(&mut self, order: Option<u64>, message: impl Into<String>) {
        if self.violations.len() < MAX_REPORTED_VIOLATIONS {
            self.violations.push(ValidationIssue {
                order,
                message: message.into(),
            });
        } else {
            self.violations_truncated = true;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScheduleError {
    InvalidConfig(String),
    DurationLimitExceeded { duration: u64, limit: u64 },
    TooManyEvents { count: usize, limit: usize },
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(message) => write!(f, "invalid configuration: {message}"),
            Self::DurationLimitExceeded { duration, limit } => write!(
                f,
                "simulated duration {duration} exceeds configured limit {limit}"
            ),
            Self::TooManyEvents { count, limit } => {
                write!(
                    f,
                    "event count would reach {count}, exceeding limit {limit}"
                )
            }
        }
    }
}

impl std::error::Error for ScheduleError {}

#[derive(Debug)]
pub struct JsonlError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for JsonlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for JsonlError {}

fn is_probability(value: f64) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}

fn validate_config(config: &Config) -> Result<(), ScheduleError> {
    if config.duration == 0 {
        return Err(ScheduleError::InvalidConfig(
            "duration must be positive".into(),
        ));
    }
    if config.max_duration == 0 || config.max_duration > DEFAULT_MAX_DURATION {
        return Err(ScheduleError::InvalidConfig(format!(
            "max_duration must be in 1..={DEFAULT_MAX_DURATION}"
        )));
    }
    if config.duration > config.max_duration {
        return Err(ScheduleError::DurationLimitExceeded {
            duration: config.duration,
            limit: config.max_duration,
        });
    }
    if config.max_events == 0 || config.max_events > DEFAULT_MAX_EVENTS {
        return Err(ScheduleError::InvalidConfig(format!(
            "max_events must be in 1..={DEFAULT_MAX_EVENTS}"
        )));
    }
    if config.nodes.is_empty() || config.nodes.len() > MAX_CONFIG_NODES {
        return Err(ScheduleError::InvalidConfig(format!(
            "nodes must contain 1..={MAX_CONFIG_NODES} entries"
        )));
    }
    let mut node_names = BTreeSet::new();
    if config
        .nodes
        .iter()
        .any(|node| node.trim().is_empty() || !node_names.insert(node))
    {
        return Err(ScheduleError::InvalidConfig(
            "node names must be nonempty and unique".into(),
        ));
    }
    if !is_probability(config.event_rate) || !is_probability(config.burst_probability) {
        return Err(ScheduleError::InvalidConfig(
            "event_rate and burst_probability must be finite values in [0,1]".into(),
        ));
    }
    match config.burst_distribution {
        BurstDistribution::Uniform { min, max } => {
            if min < 2 || max < min || max as usize > config.max_events {
                return Err(ScheduleError::InvalidConfig(
                    "uniform burst sizes require 2 <= min <= max <= max_events".into(),
                ));
            }
        }
        BurstDistribution::Geometric {
            max,
            continuation_probability,
        } => {
            if max < 2 || max as usize > config.max_events {
                return Err(ScheduleError::InvalidConfig(
                    "geometric burst max must be in 2..=max_events".into(),
                ));
            }
            if !is_probability(continuation_probability) {
                return Err(ScheduleError::InvalidConfig(
                    "geometric continuation_probability must be finite and in [0,1]".into(),
                ));
            }
        }
    }
    if matches!(config.scope, Scope::PerLink) && config.nodes.len() < 2 {
        return Err(ScheduleError::InvalidConfig(
            "per_link scope needs at least two nodes".into(),
        ));
    }
    let weights = [
        config.fault_weights.delay,
        config.fault_weights.loss,
        config.fault_weights.duplicate,
        config.fault_weights.restart,
    ];
    if weights
        .iter()
        .any(|weight| !weight.is_finite() || *weight < 0.0)
        || weights.iter().all(|weight| *weight == 0.0)
    {
        return Err(ScheduleError::InvalidConfig(
            "fault weights must be finite, nonnegative, and have a positive total".into(),
        ));
    }
    if config.fault_weights.delay > 0.0 && config.max_delay_millis == 0 {
        return Err(ScheduleError::InvalidConfig(
            "max_delay_millis must be positive when delay faults are enabled".into(),
        ));
    }
    Ok(())
}

/// SplitMix64 is deliberately local so a crate RNG upgrade cannot alter replay output.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / ((1_u64 << 53) as f64)
    }

    fn below(&mut self, bound: u64) -> u64 {
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let value = self.next();
            if value >= threshold {
                return value % bound;
            }
        }
    }
}

fn sample_burst(rng: &mut Rng, distribution: &BurstDistribution) -> u32 {
    match *distribution {
        BurstDistribution::Uniform { min, max } => min + rng.below(u64::from(max - min + 1)) as u32,
        BurstDistribution::Geometric {
            max,
            continuation_probability,
        } => {
            let mut size = 2;
            while size < max && rng.unit() < continuation_probability {
                size += 1;
            }
            size
        }
    }
}

fn sample_fault(rng: &mut Rng, config: &Config) -> Fault {
    let weights = [
        config.fault_weights.delay,
        config.fault_weights.loss,
        config.fault_weights.duplicate,
        config.fault_weights.restart,
    ];
    let scale = weights.iter().copied().fold(0.0_f64, f64::max);
    let normalized = weights.map(|weight| weight / scale);
    let total: f64 = normalized.iter().sum();
    let choice = rng.unit() * total;
    let mut cumulative = 0.0;
    let mut selected = None;
    for (index, weight) in normalized.iter().copied().enumerate() {
        cumulative += weight;
        if weight > 0.0 && choice < cumulative {
            selected = Some(index);
            break;
        }
    }
    match selected.unwrap_or_else(|| {
        normalized
            .iter()
            .rposition(|weight| *weight > 0.0)
            .unwrap_or(0)
    }) {
        0 => Fault::Delay {
            millis: 1 + rng.below(config.max_delay_millis),
        },
        1 => Fault::Loss,
        2 => Fault::Duplicate {
            copies: 2 + rng.below(3) as u32,
        },
        _ => Fault::Restart,
    }
}

fn sample_target(rng: &mut Rng, config: &Config, fault: &Fault) -> Target {
    if matches!(fault, Fault::Restart) || matches!(config.scope, Scope::PerNode) {
        let index = rng.below(config.nodes.len() as u64) as usize;
        return Target::Node {
            node: config.nodes[index].clone(),
        };
    }

    let from_index = rng.below(config.nodes.len() as u64) as usize;
    let mut to_index = rng.below((config.nodes.len() - 1) as u64) as usize;
    if to_index >= from_index {
        to_index += 1;
    }
    Target::Link {
        from: config.nodes[from_index].clone(),
        to: config.nodes[to_index].clone(),
    }
}

#[derive(Clone, Copy)]
enum FaultClass {
    Delay = 0,
    Loss = 1,
    Duplicate = 2,
    Restart = 3,
}

impl FaultClass {
    fn from_fault(fault: &Fault) -> Self {
        match fault {
            Fault::Delay { .. } => Self::Delay,
            Fault::Loss => Self::Loss,
            Fault::Duplicate { .. } => Self::Duplicate,
            Fault::Restart => Self::Restart,
        }
    }
}

fn conflicts(existing: &[bool; 4], candidate: FaultClass) -> bool {
    match candidate {
        FaultClass::Loss => {
            existing[FaultClass::Delay as usize] || existing[FaultClass::Duplicate as usize]
        }
        FaultClass::Delay | FaultClass::Duplicate => existing[FaultClass::Loss as usize],
        FaultClass::Restart => existing[FaultClass::Restart as usize],
    }
}

/// Generate a stable schedule from the configuration's seed.
pub fn generate(config: &Config) -> Result<Schedule, ScheduleError> {
    validate_config(config)?;
    let mut rng = Rng(config.seed);
    let mut events = Vec::new();
    let mut tick = 0;

    while tick < config.duration {
        if rng.unit() < config.event_rate {
            let count = if rng.unit() < config.burst_probability {
                sample_burst(&mut rng, &config.burst_distribution)
            } else {
                1
            };
            // Conflicting same-tick candidates are skipped. This makes even a dense
            // burst produce a valid replay schedule while keeping work bounded by
            // max_events per tick through validation of the configured burst size.
            let mut tick_faults = BTreeMap::<Target, [bool; 4]>::new();
            for _ in 0..count {
                let fault = sample_fault(&mut rng, config);
                let target = sample_target(&mut rng, config, &fault);
                let class = FaultClass::from_fault(&fault);
                let seen = tick_faults.entry(target.clone()).or_insert([false; 4]);
                if conflicts(seen, class) {
                    continue;
                }
                seen[class as usize] = true;
                if events.len() == config.max_events {
                    return Err(ScheduleError::TooManyEvents {
                        count: events.len() + 1,
                        limit: config.max_events,
                    });
                }
                events.push(Event {
                    start: tick,
                    end: tick + 1,
                    order: events.len() as u64,
                    target,
                    fault,
                });
            }
        }
        tick += 1;
    }

    Ok(Schedule {
        seed: config.seed,
        duration: config.duration,
        nodes: config.nodes.clone(),
        events,
    })
}

fn target_is_valid(target: &Target, node_names: &BTreeSet<&str>) -> Result<(), &'static str> {
    match target {
        Target::Node { node } if node.trim().is_empty() => Err("target node name must be nonempty"),
        Target::Node { node } if !node_names.contains(node.as_str()) => {
            Err("target node is absent from the schedule topology")
        }
        Target::Link { from, to } if from.trim().is_empty() || to.trim().is_empty() => {
            Err("link endpoint names must be nonempty")
        }
        Target::Link { from, to } if from == to => Err("link endpoints must be distinct"),
        Target::Link { from, .. } if !node_names.contains(from.as_str()) => {
            Err("link source is absent from the schedule topology")
        }
        Target::Link { to, .. } if !node_names.contains(to.as_str()) => {
            Err("link destination is absent from the schedule topology")
        }
        _ => Ok(()),
    }
}

fn fault_parameter_error(fault: &Fault) -> Option<&'static str> {
    match fault {
        Fault::Delay { millis: 0 } => Some("delay must be positive"),
        Fault::Duplicate { copies } if *copies < 2 => Some("duplicate copies must be at least two"),
        _ => None,
    }
}

fn target_fault_error(target: &Target, fault: &Fault) -> Option<&'static str> {
    if matches!(fault, Fault::Restart) && !matches!(target, Target::Node { .. }) {
        Some("restart faults must target a node")
    } else {
        None
    }
}

/// Validate all structural, contradiction, event-count, and simulation-horizon bounds.
/// Overlap checks use a per-target interval sweep, so validation is O(n log n).
pub fn validate(schedule: &Schedule, limits: ValidationLimits) -> ValidationReport {
    let mut report = ValidationReport {
        event_count: schedule.events.len(),
        simulated_duration: schedule.duration,
        violations: Vec::new(),
        violations_truncated: false,
    };
    if schedule.duration == 0 {
        report.push(None, "schedule duration must be positive");
    }
    if schedule.duration > limits.max_duration {
        report.push(
            None,
            format!(
                "simulated duration {} exceeds limit {}",
                schedule.duration, limits.max_duration
            ),
        );
    }
    if schedule.events.len() > limits.max_events {
        report.push(
            None,
            format!(
                "event count {} exceeds limit {}",
                schedule.events.len(),
                limits.max_events
            ),
        );
    }
    if schedule.nodes.is_empty() || schedule.nodes.len() > MAX_CONFIG_NODES {
        report.push(
            None,
            format!("schedule topology must contain 1..={MAX_CONFIG_NODES} nodes"),
        );
    }
    let mut node_names = BTreeSet::new();
    for node in &schedule.nodes {
        if node.trim().is_empty() {
            report.push(None, "schedule topology contains an empty node name");
        } else if !node_names.insert(node.as_str()) {
            report.push(None, format!("schedule topology repeats node {node:?}"));
        }
    }

    let mut orders = BTreeSet::new();
    let mut by_target = BTreeMap::<&Target, Vec<&Event>>::new();
    for event in &schedule.events {
        if event.start >= event.end || event.end > schedule.duration {
            report.push(
                Some(event.order),
                "interval must be nonempty and within the schedule horizon",
            );
        }
        if !orders.insert(event.order) {
            report.push(Some(event.order), "event order must be globally unique");
        }
        if let Err(message) = target_is_valid(&event.target, &node_names) {
            report.push(Some(event.order), message);
        }
        if let Some(message) = target_fault_error(&event.target, &event.fault) {
            report.push(Some(event.order), message);
        }
        if let Some(message) = fault_parameter_error(&event.fault) {
            report.push(Some(event.order), message);
        }
        if event.start < event.end && event.end <= schedule.duration {
            by_target.entry(&event.target).or_default().push(event);
        }
    }

    for events in by_target.values_mut() {
        events.sort_by_key(|event| (event.start, event.end, event.order));
        let mut active_by_end = BTreeMap::<u64, Vec<FaultClass>>::new();
        let mut active_counts = [0_usize; 4];
        for event in events.iter().copied() {
            while let Some((&end, _)) = active_by_end.first_key_value() {
                if end > event.start {
                    break;
                }
                if let Some(expired) = active_by_end.remove(&end) {
                    for class in expired {
                        active_counts[class as usize] -= 1;
                    }
                }
            }
            let class = FaultClass::from_fault(&event.fault);
            let conflicts_with_active = match class {
                FaultClass::Loss => {
                    active_counts[FaultClass::Delay as usize] > 0
                        || active_counts[FaultClass::Duplicate as usize] > 0
                }
                FaultClass::Delay | FaultClass::Duplicate => {
                    active_counts[FaultClass::Loss as usize] > 0
                }
                FaultClass::Restart => active_counts[FaultClass::Restart as usize] > 0,
            };
            if conflicts_with_active {
                report.push(
                    Some(event.order),
                    "fault overlaps a contradictory fault on the same target",
                );
            }
            active_by_end.entry(event.end).or_default().push(class);
            active_counts[class as usize] += 1;
        }
    }
    report
}

/// Serialize a canonical JSONL representation ordered by `(start, order)`.
pub fn to_jsonl(schedule: &Schedule) -> Result<String, serde_json::Error> {
    let mut output = String::new();
    output.push_str(&serde_json::to_string(&ScheduleRecord::Schedule {
        seed: schedule.seed,
        duration: schedule.duration,
        nodes: schedule.nodes.clone(),
    })?);
    output.push('\n');
    let mut events: Vec<&Event> = schedule.events.iter().collect();
    events.sort_by_key(|event| (event.start, event.order));
    for event in events {
        output.push_str(&serde_json::to_string(&ScheduleRecord::Event {
            event: event.clone(),
        })?);
        output.push('\n');
    }
    Ok(output)
}

/// Parse a JSONL schedule while enforcing a hard event parsing bound.
pub fn read_jsonl<R: BufRead>(reader: R, max_events: usize) -> Result<Schedule, JsonlError> {
    let mut header = None;
    let mut events = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line_number = index + 1;
        let line = line.map_err(|error| JsonlError {
            line: line_number,
            message: error.to_string(),
        })?;
        if line.trim().is_empty() {
            continue;
        }
        let record = serde_json::from_str::<ScheduleRecord>(&line).map_err(|error| JsonlError {
            line: line_number,
            message: error.to_string(),
        })?;
        match record {
            ScheduleRecord::Schedule {
                seed,
                duration,
                nodes,
            } => {
                if header.is_some() {
                    return Err(JsonlError {
                        line: line_number,
                        message: "schedule header must occur exactly once".into(),
                    });
                }
                if !events.is_empty() {
                    return Err(JsonlError {
                        line: line_number,
                        message: "schedule header must precede all events".into(),
                    });
                }
                header = Some((seed, duration, nodes));
            }
            ScheduleRecord::Event { event } => {
                if header.is_none() {
                    return Err(JsonlError {
                        line: line_number,
                        message: "schedule header must precede all events".into(),
                    });
                }
                if events.len() >= max_events {
                    return Err(JsonlError {
                        line: line_number,
                        message: format!("input exceeds the {max_events}-event parsing bound"),
                    });
                }
                events.push(event);
            }
        }
    }
    let (seed, duration, nodes) = header.ok_or_else(|| JsonlError {
        line: 0,
        message: "schedule header is required".into(),
    })?;
    Ok(Schedule {
        seed,
        duration,
        nodes,
        events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            seed: 42,
            duration: 50,
            max_duration: 100,
            event_rate: 0.3,
            burst_probability: 0.5,
            burst_distribution: BurstDistribution::Uniform { min: 2, max: 4 },
            scope: Scope::PerLink,
            nodes: vec!["a".into(), "b".into(), "c".into()],
            fault_weights: FaultWeights::default(),
            max_events: 500,
            max_delay_millis: 100,
        }
    }

    fn limits(max_events: usize, max_duration: u64) -> ValidationLimits {
        ValidationLimits {
            max_events,
            max_duration,
        }
    }

    fn node_event(start: u64, end: u64, order: u64, fault: Fault) -> Event {
        Event {
            start,
            end,
            order,
            target: Target::Node { node: "n".into() },
            fault,
        }
    }

    #[test]
    fn seeded_jsonl_is_byte_identical_and_targets_valid() {
        let config = config();
        let first = to_jsonl(&generate(&config).unwrap()).unwrap();
        let second = to_jsonl(&generate(&config).unwrap()).unwrap();
        assert_eq!(first, second);
        let schedule = read_jsonl(first.as_bytes(), config.max_events).unwrap();
        assert!(validate(&schedule, limits(config.max_events, config.max_duration)).is_valid());
    }

    #[test]
    fn geometric_bursts_and_node_restarts_are_supported_in_link_scope() {
        let mut config = config();
        config.scope = Scope::PerLink;
        config.burst_probability = 1.0;
        config.burst_distribution = BurstDistribution::Geometric {
            max: 3,
            continuation_probability: 1.0,
        };
        config.fault_weights = FaultWeights {
            delay: 0.0,
            loss: 0.0,
            duplicate: 0.0,
            restart: 1.0,
        };
        let schedule = generate(&config).unwrap();
        assert!(schedule.events.iter().all(|event| {
            matches!(event.target, Target::Node { .. }) && matches!(event.fault, Fault::Restart)
        }));
    }

    #[test]
    fn validator_allows_half_open_touching_and_distinct_target_overlaps() {
        let schedule = Schedule {
            seed: 1,
            duration: 10,
            nodes: vec!["n".into(), "m".into()],
            events: vec![
                node_event(1, 3, 0, Fault::Delay { millis: 2 }),
                node_event(3, 5, 1, Fault::Loss),
                Event {
                    start: 2,
                    end: 4,
                    order: 2,
                    target: Target::Node { node: "m".into() },
                    fault: Fault::Restart,
                },
            ],
        };
        assert!(validate(&schedule, limits(10, 10)).is_valid());
    }

    #[test]
    fn validator_reports_contradictions_topology_and_both_global_bounds() {
        let schedule = Schedule {
            seed: 1,
            duration: 11,
            nodes: vec!["n".into()],
            events: vec![
                node_event(1, 5, 0, Fault::Loss),
                node_event(4, 6, 1, Fault::Delay { millis: 1 }),
                Event {
                    start: 7,
                    end: 8,
                    order: 2,
                    target: Target::Node {
                        node: "missing".into(),
                    },
                    fault: Fault::Restart,
                },
                Event {
                    start: 8,
                    end: 9,
                    order: 3,
                    target: Target::Link {
                        from: "n".into(),
                        to: "n".into(),
                    },
                    fault: Fault::Restart,
                },
                node_event(10, 12, 4, Fault::Delay { millis: 0 }),
            ],
        };
        let report = validate(&schedule, limits(3, 10));
        assert!(!report.is_valid());
        let messages: Vec<&str> = report
            .violations
            .iter()
            .map(|issue| issue.message.as_str())
            .collect();
        assert!(messages.iter().any(|message| message.contains("duration")));
        assert!(messages
            .iter()
            .any(|message| message.contains("event count")));
        assert!(messages
            .iter()
            .any(|message| message.contains("contradictory")));
        assert!(messages.iter().any(|message| message.contains("absent")));
        assert!(messages.iter().any(|message| message.contains("distinct")));
        assert!(messages.iter().any(|message| message.contains("interval")));
        assert!(messages
            .iter()
            .any(|message| message.contains("delay must be positive")));
        assert!(messages
            .iter()
            .any(|message| message.contains("restart faults")));
    }

    #[test]
    fn jsonl_requires_header_first_and_preserves_explicit_tie_order() {
        let input = concat!(
            "{\"record\":\"schedule\",\"seed\":1,\"duration\":4,\"nodes\":[\"n\"]}\n",
            "{\"record\":\"event\",\"start\":1,\"end\":2,\"order\":8,\"target\":{\"kind\":\"node\",\"node\":\"n\"},\"fault\":{\"type\":\"loss\"}}\n",
            "{\"record\":\"event\",\"start\":1,\"end\":2,\"order\":3,\"target\":{\"kind\":\"node\",\"node\":\"n\"},\"fault\":{\"type\":\"restart\"}}\n"
        );
        let schedule = read_jsonl(input.as_bytes(), 10).unwrap();
        let serialized = to_jsonl(&schedule).unwrap();
        let first_event = serialized.lines().nth(1).unwrap();
        assert!(first_event.contains("\"order\":3"));
        assert!(read_jsonl(
            input
                .lines()
                .skip(1)
                .collect::<Vec<_>>()
                .join("\n")
                .as_bytes(),
            10
        )
        .is_err());
    }

    #[test]
    fn invalid_config_bounds_are_rejected_before_generation() {
        let mut config = config();
        config.duration = config.max_duration + 1;
        assert!(matches!(
            generate(&config),
            Err(ScheduleError::DurationLimitExceeded { .. })
        ));
    }
}
