use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const SCHEMA_VERSION: u32 = 1;
const MILLIS_PER_SECOND: u128 = 1_000;
const UTILIZATION_SCALE: u128 = 1_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u32,
    pub name: String,
    pub observation_window_ms: u64,
    pub budgets: Budgets,
    pub accounting: Accounting,
    pub classes: Vec<ConnectionClass>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Budgets {
    pub socket_memory_bytes: u64,
    pub send_queue_bytes: u64,
    pub receive_queue_bytes: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Accounting {
    pub tcp: ProtocolAccounting,
    pub udp: ProtocolAccounting,
}

impl Accounting {
    fn for_protocol(self, protocol: Protocol) -> ProtocolAccounting {
        match protocol {
            Protocol::Tcp => self.tcp,
            Protocol::Udp => self.udp,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProtocolAccounting {
    pub per_socket_bytes: u64,
    pub skb_overhead_bytes: u64,
    pub segment_payload_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConnectionClass {
    pub name: String,
    pub protocol: Protocol,
    pub connections: u64,
    /// Effective per-socket queue caps. Linux's SO_SNDBUF/SO_RCVBUF setsockopt
    /// transformations are deliberately outside this input schema.
    pub send_buffer_bytes: u64,
    pub receive_buffer_bytes: u64,
    pub send_rate_bytes_per_second: u64,
    pub receive_rate_bytes_per_second: u64,
    pub send_service_bytes_per_second: u64,
    pub receive_service_bytes_per_second: u64,
    /// Duration over which the bounded extra bytes arrive uniformly.
    pub burst_window_ms: u64,
    pub send_burst_bytes: u64,
    pub receive_burst_bytes: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Tcp,
    Udp,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub schema_version: u32,
    pub workload: String,
    pub observation_window_ms: u64,
    pub budgets: Budgets,
    pub accounting: Accounting,
    pub estimator: String,
    pub classes: Vec<ClassEstimate>,
    pub totals: Totals,
    pub sensitivity: Vec<Sensitivity>,
    pub capacity_cliff: CapacityCliff,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ClassEstimate {
    pub class: ConnectionClass,
    pub per_connection_socket_memory_bytes: u64,
    pub per_connection_total_memory_bytes: u64,
    pub send: DirectionReport,
    pub receive: DirectionReport,
    pub aggregate_socket_memory_bytes: u64,
    pub aggregate_total_memory_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DirectionReport {
    pub per_connection: QueueEstimate,
    pub aggregate: QueueAggregate,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct QueueEstimate {
    pub baseline_backlog_bytes: u64,
    pub burst_bytes: u64,
    pub demanded_payload_bytes: u64,
    pub configured_buffer_bytes: u64,
    pub occupied_payload_bytes: u64,
    pub configured_shortfall_bytes: u64,
    pub burst_headroom_bytes: u64,
    pub burst_shortfall_bytes: u64,
    pub skb_count: u64,
    pub charged_memory_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct QueueAggregate {
    pub demanded_payload_bytes: u64,
    pub occupied_payload_bytes: u64,
    pub configured_shortfall_bytes: u64,
    pub burst_headroom_bytes: u64,
    pub burst_shortfall_bytes: u64,
    pub skb_count: u64,
    pub charged_memory_bytes: u64,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct Totals {
    pub connections: u64,
    pub socket_memory_bytes: u64,
    pub send_queue_bytes: u64,
    pub receive_queue_bytes: u64,
    pub send_queue_memory_bytes: u64,
    pub receive_queue_memory_bytes: u64,
    pub total_memory_bytes: u64,
    pub configured_send_shortfall_bytes: u64,
    pub configured_receive_shortfall_bytes: u64,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Sensitivity {
    pub rank: usize,
    pub resource: Resource,
    pub usage_bytes: u64,
    pub budget_bytes: u64,
    pub headroom_bytes: u64,
    pub over_budget_bytes: u64,
    pub utilization_ppm: Option<u64>,
    /// Maximum total connection count at the current class mix. A zero-usage
    /// budget has no finite count limit and is represented as `null`.
    pub feasible_connections: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    SocketMemory,
    SendQueue,
    ReceiveQueue,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CapacityCliff {
    pub current_workload_within_budgets: bool,
    pub configured_buffers_clipped: bool,
    pub feasible_connections_at_mix: Option<u64>,
    pub limiting_resource: Option<Resource>,
    pub configured_buffer_cliffs: Vec<ConfiguredBufferCliff>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ConfiguredBufferCliff {
    pub class: String,
    pub direction: ResourceDirection,
    pub clipped_connections: u64,
    pub aggregate_shortfall_bytes: u64,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceDirection {
    Send,
    Receive,
}

impl Workload {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "schema_version must be {SCHEMA_VERSION}, got {}",
                self.schema_version
            ));
        }
        if self.name.trim().is_empty() {
            return Err("name must be non-empty".into());
        }
        if self.observation_window_ms == 0 {
            return Err("observation_window_ms must be positive".into());
        }
        for (protocol, assumptions) in [("tcp", self.accounting.tcp), ("udp", self.accounting.udp)]
        {
            if assumptions.segment_payload_bytes == 0 {
                return Err(format!(
                    "accounting.{protocol}.segment_payload_bytes must be positive"
                ));
            }
        }
        if self.classes.is_empty() {
            return Err("classes must contain at least one connection class".into());
        }

        let mut names = BTreeSet::new();
        let mut total_connections = 0_u64;
        for class in &self.classes {
            if class.name.trim().is_empty() {
                return Err("class names must be non-empty".into());
            }
            if !names.insert(class.name.as_str()) {
                return Err(format!("duplicate class name {:?}", class.name));
            }
            if class.connections == 0 {
                return Err(format!(
                    "class {:?} must have at least one connection",
                    class.name
                ));
            }
            if class.burst_window_ms > self.observation_window_ms {
                return Err(format!(
                    "class {:?} burst_window_ms exceeds observation_window_ms",
                    class.name
                ));
            }
            total_connections =
                checked_add(total_connections, class.connections, "connection count")?;
        }
        if total_connections == 0 {
            return Err("total connection count must be positive".into());
        }
        Ok(())
    }

    pub fn estimate(&self) -> Result<Report, String> {
        self.validate()?;
        let mut class_estimates = Vec::with_capacity(self.classes.len());
        let mut totals = Totals {
            connections: 0,
            socket_memory_bytes: 0,
            send_queue_bytes: 0,
            receive_queue_bytes: 0,
            send_queue_memory_bytes: 0,
            receive_queue_memory_bytes: 0,
            total_memory_bytes: 0,
            configured_send_shortfall_bytes: 0,
            configured_receive_shortfall_bytes: 0,
        };
        let mut configured_buffer_cliffs = Vec::new();

        for class in &self.classes {
            let accounting = self.accounting.for_protocol(class.protocol);
            let send = estimate_direction(
                DirectionInput {
                    rate_bytes_per_second: class.send_rate_bytes_per_second,
                    service_bytes_per_second: class.send_service_bytes_per_second,
                    burst_window_ms: class.burst_window_ms,
                    burst_bytes: class.send_burst_bytes,
                    configured_buffer_bytes: class.send_buffer_bytes,
                },
                self.observation_window_ms,
                accounting,
                class.connections,
            )?;
            let receive = estimate_direction(
                DirectionInput {
                    rate_bytes_per_second: class.receive_rate_bytes_per_second,
                    service_bytes_per_second: class.receive_service_bytes_per_second,
                    burst_window_ms: class.burst_window_ms,
                    burst_bytes: class.receive_burst_bytes,
                    configured_buffer_bytes: class.receive_buffer_bytes,
                },
                self.observation_window_ms,
                accounting,
                class.connections,
            )?;
            let aggregate_socket_memory_bytes = checked_mul(
                accounting.per_socket_bytes,
                class.connections,
                "aggregate socket memory",
            )?;
            let per_connection_total_memory_bytes = checked_add(
                checked_add(
                    accounting.per_socket_bytes,
                    send.per_connection.charged_memory_bytes,
                    "per-connection send memory",
                )?,
                receive.per_connection.charged_memory_bytes,
                "per-connection total memory",
            )?;
            let aggregate_total_memory_bytes = checked_add(
                aggregate_socket_memory_bytes,
                checked_add(
                    send.aggregate.charged_memory_bytes,
                    receive.aggregate.charged_memory_bytes,
                    "aggregate queue memory",
                )?,
                "aggregate socket memory",
            )?;

            totals.connections =
                checked_add(totals.connections, class.connections, "connection count")?;
            totals.socket_memory_bytes = checked_add(
                totals.socket_memory_bytes,
                aggregate_socket_memory_bytes,
                "aggregate socket memory",
            )?;
            totals.send_queue_bytes = checked_add(
                totals.send_queue_bytes,
                send.aggregate.occupied_payload_bytes,
                "aggregate send queue payload",
            )?;
            totals.receive_queue_bytes = checked_add(
                totals.receive_queue_bytes,
                receive.aggregate.occupied_payload_bytes,
                "aggregate receive queue payload",
            )?;
            totals.send_queue_memory_bytes = checked_add(
                totals.send_queue_memory_bytes,
                send.aggregate.charged_memory_bytes,
                "aggregate send queue memory",
            )?;
            totals.receive_queue_memory_bytes = checked_add(
                totals.receive_queue_memory_bytes,
                receive.aggregate.charged_memory_bytes,
                "aggregate receive queue memory",
            )?;
            totals.total_memory_bytes = checked_add(
                totals.total_memory_bytes,
                aggregate_total_memory_bytes,
                "aggregate total socket memory",
            )?;
            totals.configured_send_shortfall_bytes = checked_add(
                totals.configured_send_shortfall_bytes,
                send.aggregate.configured_shortfall_bytes,
                "aggregate send buffer shortfall",
            )?;
            totals.configured_receive_shortfall_bytes = checked_add(
                totals.configured_receive_shortfall_bytes,
                receive.aggregate.configured_shortfall_bytes,
                "aggregate receive buffer shortfall",
            )?;

            if send.aggregate.configured_shortfall_bytes > 0 {
                configured_buffer_cliffs.push(ConfiguredBufferCliff {
                    class: class.name.clone(),
                    direction: ResourceDirection::Send,
                    clipped_connections: class.connections,
                    aggregate_shortfall_bytes: send.aggregate.configured_shortfall_bytes,
                });
            }
            if receive.aggregate.configured_shortfall_bytes > 0 {
                configured_buffer_cliffs.push(ConfiguredBufferCliff {
                    class: class.name.clone(),
                    direction: ResourceDirection::Receive,
                    clipped_connections: class.connections,
                    aggregate_shortfall_bytes: receive.aggregate.configured_shortfall_bytes,
                });
            }

            class_estimates.push(ClassEstimate {
                class: class.clone(),
                per_connection_socket_memory_bytes: accounting.per_socket_bytes,
                per_connection_total_memory_bytes,
                send,
                receive,
                aggregate_socket_memory_bytes,
                aggregate_total_memory_bytes,
            });
        }

        let mut sensitivity = vec![
            sensitivity(
                Resource::SocketMemory,
                totals.total_memory_bytes,
                self.budgets.socket_memory_bytes,
                totals.connections,
            )?,
            sensitivity(
                Resource::SendQueue,
                totals.send_queue_bytes,
                self.budgets.send_queue_bytes,
                totals.connections,
            )?,
            sensitivity(
                Resource::ReceiveQueue,
                totals.receive_queue_bytes,
                self.budgets.receive_queue_bytes,
                totals.connections,
            )?,
        ];
        sensitivity.sort_by(|left, right| {
            capacity_order(left.feasible_connections, right.feasible_connections)
                .then_with(|| resource_order(left.resource).cmp(&resource_order(right.resource)))
        });
        for (index, item) in sensitivity.iter_mut().enumerate() {
            item.rank = index + 1;
        }

        let feasible_connections_at_mix = sensitivity
            .iter()
            .filter_map(|item| item.feasible_connections)
            .min();
        let limiting_resource = feasible_connections_at_mix.and_then(|minimum| {
            sensitivity
                .iter()
                .find(|item| item.feasible_connections == Some(minimum))
                .map(|item| item.resource)
        });
        let current_workload_within_budgets = totals.total_memory_bytes
            <= self.budgets.socket_memory_bytes
            && totals.send_queue_bytes <= self.budgets.send_queue_bytes
            && totals.receive_queue_bytes <= self.budgets.receive_queue_bytes;
        let configured_buffers_clipped = !configured_buffer_cliffs.is_empty();
        configured_buffer_cliffs.sort_by(|left, right| {
            right
                .aggregate_shortfall_bytes
                .cmp(&left.aggregate_shortfall_bytes)
                .then_with(|| left.class.cmp(&right.class))
                .then_with(|| {
                    direction_order(left.direction).cmp(&direction_order(right.direction))
                })
        });

        Ok(Report {
            schema_version: SCHEMA_VERSION,
            workload: self.name.clone(),
            observation_window_ms: self.observation_window_ms,
            budgets: self.budgets,
            accounting: self.accounting,
            estimator: "observation window split into pre-burst and uniform-burst intervals; service drains both baseline and burst traffic; protocol-specific accounting is applied; payload occupancy is capped by effective socket buffers".into(),
            classes: class_estimates,
            totals,
            sensitivity,
            capacity_cliff: CapacityCliff {
                current_workload_within_budgets,
                configured_buffers_clipped,
                feasible_connections_at_mix,
                limiting_resource,
                configured_buffer_cliffs,
            },
        })
    }
}

#[derive(Clone, Copy)]
struct DirectionInput {
    rate_bytes_per_second: u64,
    service_bytes_per_second: u64,
    burst_window_ms: u64,
    burst_bytes: u64,
    configured_buffer_bytes: u64,
}

fn estimate_direction(
    input: DirectionInput,
    observation_window_ms: u64,
    accounting: ProtocolAccounting,
    connections: u64,
) -> Result<DirectionReport, String> {
    let baseline_backlog = positive_net_backlog(
        input.rate_bytes_per_second,
        input.service_bytes_per_second,
        observation_window_ms,
        "baseline backlog",
    )?;
    let pre_burst_window_ms = observation_window_ms - input.burst_window_ms;
    let pre_burst_backlog = positive_net_backlog(
        input.rate_bytes_per_second,
        input.service_bytes_per_second,
        pre_burst_window_ms,
        "pre-burst backlog",
    )?;
    let (burst_increases_queue, burst_delta_bytes) = net_interval_delta(
        input.rate_bytes_per_second,
        input.service_bytes_per_second,
        input.burst_window_ms,
        input.burst_bytes,
    )?;
    let burst_end_backlog = if burst_increases_queue {
        checked_add(
            pre_burst_backlog,
            burst_delta_bytes,
            "burst interval queue demand",
        )?
    } else {
        pre_burst_backlog.saturating_sub(burst_delta_bytes)
    };
    let demanded = pre_burst_backlog.max(burst_end_backlog);
    let burst_increment = demanded.saturating_sub(baseline_backlog);
    let occupied = demanded.min(input.configured_buffer_bytes);
    let configured_shortfall = demanded - occupied;
    let burst_headroom = input
        .configured_buffer_bytes
        .saturating_sub(baseline_backlog);
    let burst_shortfall = burst_increment.saturating_sub(burst_headroom);
    let skb_count = ceil_div(occupied, accounting.segment_payload_bytes)?;
    let skb_memory = checked_mul(
        skb_count,
        accounting.skb_overhead_bytes,
        "skb accounting overhead",
    )?;
    let charged_memory = checked_add(occupied, skb_memory, "charged queue memory")?;
    let per_connection = QueueEstimate {
        baseline_backlog_bytes: baseline_backlog,
        burst_bytes: input.burst_bytes,
        demanded_payload_bytes: demanded,
        configured_buffer_bytes: input.configured_buffer_bytes,
        occupied_payload_bytes: occupied,
        configured_shortfall_bytes: configured_shortfall,
        burst_headroom_bytes: burst_headroom,
        burst_shortfall_bytes: burst_shortfall,
        skb_count,
        charged_memory_bytes: charged_memory,
    };
    let aggregate = QueueAggregate {
        demanded_payload_bytes: checked_mul(demanded, connections, "aggregate queue demand")?,
        occupied_payload_bytes: checked_mul(occupied, connections, "aggregate queue occupancy")?,
        configured_shortfall_bytes: checked_mul(
            configured_shortfall,
            connections,
            "aggregate configured buffer shortfall",
        )?,
        burst_headroom_bytes: checked_mul(burst_headroom, connections, "aggregate burst headroom")?,
        burst_shortfall_bytes: checked_mul(
            burst_shortfall,
            connections,
            "aggregate burst shortfall",
        )?,
        skb_count: checked_mul(skb_count, connections, "aggregate skb count")?,
        charged_memory_bytes: checked_mul(charged_memory, connections, "aggregate queue memory")?,
    };
    Ok(DirectionReport {
        per_connection,
        aggregate,
    })
}

fn sensitivity(
    resource: Resource,
    usage_bytes: u64,
    budget_bytes: u64,
    current_connections: u64,
) -> Result<Sensitivity, String> {
    let feasible_connections = if usage_bytes == 0 {
        None
    } else {
        let numerator = u128::from(budget_bytes)
            .checked_mul(u128::from(current_connections))
            .ok_or_else(|| "capacity calculation overflow".to_string())?;
        let count = numerator / u128::from(usage_bytes);
        Some(
            u64::try_from(count)
                .map_err(|_| "feasible connection count exceeds u64".to_string())?,
        )
    };
    let utilization_ppm = if budget_bytes == 0 {
        (usage_bytes == 0).then_some(0)
    } else {
        let scaled = u128::from(usage_bytes)
            .checked_mul(UTILIZATION_SCALE)
            .ok_or_else(|| "utilization calculation overflow".to_string())?
            / u128::from(budget_bytes);
        Some(u64::try_from(scaled).map_err(|_| "utilization exceeds u64".to_string())?)
    };
    Ok(Sensitivity {
        rank: 0,
        resource,
        usage_bytes,
        budget_bytes,
        headroom_bytes: budget_bytes.saturating_sub(usage_bytes),
        over_budget_bytes: usage_bytes.saturating_sub(budget_bytes),
        utilization_ppm,
        feasible_connections,
    })
}

fn positive_net_backlog(
    rate_per_second: u64,
    service_per_second: u64,
    duration_ms: u64,
    label: &str,
) -> Result<u64, String> {
    if rate_per_second <= service_per_second {
        return Ok(0);
    }
    let net_bytes_millis = u128::from(rate_per_second - service_per_second)
        .checked_mul(u128::from(duration_ms))
        .ok_or_else(|| format!("{label} multiplication overflow"))?;
    let bytes = ceil_scaled(net_bytes_millis, label)?;
    u64::try_from(bytes).map_err(|_| format!("{label} exceed u64"))
}

fn net_interval_delta(
    rate_per_second: u64,
    service_per_second: u64,
    duration_ms: u64,
    burst_bytes: u64,
) -> Result<(bool, u64), String> {
    if rate_per_second >= service_per_second {
        let net_bytes_millis = u128::from(rate_per_second - service_per_second)
            .checked_mul(u128::from(duration_ms))
            .ok_or_else(|| "burst interval net rate multiplication overflow".to_string())?;
        let net_bytes = ceil_scaled(net_bytes_millis, "burst interval net arrivals")?;
        let net_bytes = u64::try_from(net_bytes)
            .map_err(|_| "burst interval net arrivals exceed u64".to_string())?;
        return Ok((
            true,
            checked_add(net_bytes, burst_bytes, "burst interval net arrivals")?,
        ));
    }

    let service_excess_millis = u128::from(service_per_second - rate_per_second)
        .checked_mul(u128::from(duration_ms))
        .ok_or_else(|| "burst interval service multiplication overflow".to_string())?;
    let service_excess = service_excess_millis / MILLIS_PER_SECOND;
    let service_excess = u64::try_from(service_excess)
        .map_err(|_| "burst interval service exceeds u64".to_string())?;
    if burst_bytes >= service_excess {
        Ok((true, burst_bytes - service_excess))
    } else {
        Ok((false, service_excess - burst_bytes))
    }
}

fn ceil_scaled(bytes_millis: u128, label: &str) -> Result<u128, String> {
    let quotient = bytes_millis / MILLIS_PER_SECOND;
    let remainder = bytes_millis % MILLIS_PER_SECOND;
    if remainder == 0 {
        Ok(quotient)
    } else {
        quotient
            .checked_add(1)
            .ok_or_else(|| format!("{label} rounding overflow"))
    }
}

fn ceil_div(value: u64, divisor: u64) -> Result<u64, String> {
    if divisor == 0 {
        return Err("ceil division divisor must be positive".into());
    }
    Ok(value.div_ceil(divisor))
}

fn checked_add(left: u64, right: u64, label: &str) -> Result<u64, String> {
    left.checked_add(right)
        .ok_or_else(|| format!("{label} overflow"))
}

fn checked_mul(left: u64, right: u64, label: &str) -> Result<u64, String> {
    left.checked_mul(right)
        .ok_or_else(|| format!("{label} overflow"))
}

fn capacity_order(left: Option<u64>, right: Option<u64>) -> std::cmp::Ordering {
    match (left, right) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

fn resource_order(resource: Resource) -> u8 {
    match resource {
        Resource::SocketMemory => 0,
        Resource::SendQueue => 1,
        Resource::ReceiveQueue => 2,
    }
}

fn direction_order(direction: ResourceDirection) -> u8 {
    match direction {
        ResourceDirection::Send => 0,
        ResourceDirection::Receive => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(text: &str) -> Workload {
        serde_json::from_str(text).expect("fixture schema")
    }

    #[test]
    fn fixtures_report_distinct_capacity_cliffs() {
        let idle = fixture(include_str!("../fixtures/many-idle.json"))
            .estimate()
            .unwrap();
        assert_eq!(idle.totals.total_memory_bytes, 102_400_000);
        assert_eq!(
            idle.capacity_cliff.feasible_connections_at_mix,
            Some(97_656)
        );
        assert_eq!(
            idle.capacity_cliff.limiting_resource,
            Some(Resource::SocketMemory)
        );

        let burst = fixture(include_str!("../fixtures/bursty-receive-consumers.json"))
            .estimate()
            .unwrap();
        assert_eq!(
            burst.classes[0]
                .receive
                .per_connection
                .demanded_payload_bytes,
            8_705
        );
        assert_eq!(
            burst.classes[0].receive.per_connection.burst_headroom_bytes,
            32_256
        );
        assert_eq!(burst.totals.receive_queue_bytes, 1_114_240);
        assert_eq!(burst.totals.total_memory_bytes, 1_368_192);
        assert_eq!(burst.capacity_cliff.feasible_connections_at_mix, Some(120));
        assert_eq!(
            burst.capacity_cliff.limiting_resource,
            Some(Resource::ReceiveQueue)
        );

        let asymmetric = fixture(include_str!("../fixtures/asymmetric-send-receive.json"))
            .estimate()
            .unwrap();
        assert_eq!(asymmetric.totals.connections, 120);
        assert_eq!(asymmetric.totals.send_queue_bytes, 7_208_960);
        assert_eq!(asymmetric.totals.receive_queue_bytes, 0);
        assert_eq!(asymmetric.totals.total_memory_bytes, 7_674_880);
        assert_eq!(
            asymmetric.classes[1].per_connection_socket_memory_bytes,
            768
        );
        assert_eq!(asymmetric.classes[1].class.protocol, Protocol::Udp);
        assert_eq!(
            asymmetric.capacity_cliff.feasible_connections_at_mix,
            Some(87)
        );
        assert_eq!(
            asymmetric.capacity_cliff.limiting_resource,
            Some(Resource::SendQueue)
        );
    }

    #[test]
    fn rejects_non_integer_negative_non_finite_and_out_of_range_schema_values() {
        for value in [
            "-1",
            "1.5",
            "NaN",
            "Infinity",
            "1e999",
            "18446744073709551616",
        ] {
            let json = format!(
                r#"{{"schema_version":1,"name":"bad","observation_window_ms":{value},"budgets":{{"socket_memory_bytes":1,"send_queue_bytes":1,"receive_queue_bytes":1}},"accounting":{{"tcp":{{"per_socket_bytes":1,"skb_overhead_bytes":1,"segment_payload_bytes":1}},"udp":{{"per_socket_bytes":1,"skb_overhead_bytes":1,"segment_payload_bytes":1}}}},"classes":[{{"name":"c","protocol":"tcp","connections":1,"send_buffer_bytes":1,"receive_buffer_bytes":1,"send_rate_bytes_per_second":0,"receive_rate_bytes_per_second":0,"send_service_bytes_per_second":0,"receive_service_bytes_per_second":0,"burst_window_ms":0,"send_burst_bytes":0,"receive_burst_bytes":0}}]}}"#
            );
            assert!(
                serde_json::from_str::<Workload>(&json).is_err(),
                "accepted {value}"
            );
        }
    }

    #[test]
    fn rejects_checked_arithmetic_overflow_and_invalid_assumptions() {
        let mut workload = fixture(include_str!("../fixtures/many-idle.json"));
        workload.classes[0].send_rate_bytes_per_second = u64::MAX;
        workload.observation_window_ms = u64::MAX;
        workload.classes[0].burst_window_ms = u64::MAX;
        assert!(workload.estimate().unwrap_err().contains("exceed u64"));

        let mut workload = fixture(include_str!("../fixtures/many-idle.json"));
        workload.classes[0].send_burst_bytes = u64::MAX;
        workload.classes[0].receive_burst_bytes = u64::MAX;
        workload.budgets.socket_memory_bytes = u64::MAX;
        let error = workload.estimate().unwrap_err();
        assert!(error.contains("overflow"), "unexpected error: {error}");

        let mut workload = fixture(include_str!("../fixtures/many-idle.json"));
        workload.accounting.tcp.segment_payload_bytes = 0;
        assert!(workload
            .validate()
            .unwrap_err()
            .contains("accounting.tcp.segment_payload_bytes"));
    }

    #[test]
    fn reports_configured_buffer_cliff_independently_of_queue_budget() {
        let mut workload = fixture(include_str!("../fixtures/bursty-receive-consumers.json"));
        workload.classes[0].receive_buffer_bytes = 4_096;
        workload.budgets.receive_queue_bytes = u64::MAX;
        let report = workload.estimate().unwrap();
        assert!(report.capacity_cliff.current_workload_within_budgets);
        assert!(report.capacity_cliff.configured_buffers_clipped);
        assert_eq!(
            report.classes[0]
                .receive
                .per_connection
                .configured_shortfall_bytes,
            4_609
        );
        assert_eq!(
            report.capacity_cliff.configured_buffer_cliffs[0].direction,
            ResourceDirection::Receive
        );
    }
}
