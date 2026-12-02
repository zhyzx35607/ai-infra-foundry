use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub limits: Limits,
    pub scenarios: Vec<Scenario>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Limits {
    pub tcp_rmem_max_bytes: u64,
    pub tcp_wmem_max_bytes: u64,
    pub rmem_max_bytes: u64,
    pub wmem_max_bytes: u64,
    pub tcp_mem_pages: u64,
    pub page_size_bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    pub name: String,
    pub connections: u64,
    pub target_bits_per_second: u64,
    pub rtt_millis: u64,
    pub send_buffer_bytes: u64,
    pub receive_buffer_bytes: u64,
    pub burst_bits: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub assumptions: Vec<String>,
    pub scenarios: Vec<ScenarioReport>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScenarioReport {
    pub name: String,
    pub feasible: bool,
    pub limiting_constraints: Vec<String>,
    pub requested_socket_memory_bytes: u64,
    pub kernel_socket_memory_bound_bytes: u64,
    pub tcp_memory_bound_bytes: u64,
    pub memory_pressure_percent: u64,
    pub bdp_bytes: u64,
    pub burst_duration_millis: u64,
    pub feasible_concurrency: u64,
}

pub fn plan(input: &Input) -> Result<Report, String> {
    validate(input)?;
    let l = &input.limits;
    let tcp_bound = l
        .tcp_mem_pages
        .checked_mul(l.page_size_bytes)
        .ok_or("tcp memory bound overflow")?;
    let mut scenarios = Vec::new();
    for s in &input.scenarios {
        let per_socket = s
            .send_buffer_bytes
            .checked_add(s.receive_buffer_bytes)
            .ok_or("per socket memory overflow")?;
        let requested = per_socket
            .checked_mul(s.connections)
            .ok_or("requested socket memory overflow")?;
        let bdp = mul_div_ceil(s.target_bits_per_second, s.rtt_millis, 8_000)?;
        let burst_duration = if s.target_bits_per_second == 0 {
            0
        } else {
            mul_div_ceil(s.burst_bits, 1_000, s.target_bits_per_second)?
        };
        let per_conn_bound = l
            .tcp_wmem_max_bytes
            .min(l.wmem_max_bytes)
            .checked_add(l.tcp_rmem_max_bytes.min(l.rmem_max_bytes))
            .ok_or("kernel bound overflow")?;
        let socket_bound = per_conn_bound
            .checked_mul(s.connections)
            .ok_or("kernel socket bound overflow")?;
        let bound = socket_bound.min(tcp_bound);
        let mut limits = Vec::new();
        if s.send_buffer_bytes > l.tcp_wmem_max_bytes || s.send_buffer_bytes > l.wmem_max_bytes {
            limits.push("send_buffer_exceeds_kernel_cap".to_string());
        }
        if s.receive_buffer_bytes > l.tcp_rmem_max_bytes
            || s.receive_buffer_bytes > l.rmem_max_bytes
        {
            limits.push("receive_buffer_exceeds_kernel_cap".to_string());
        }
        if requested > tcp_bound {
            limits.push("requested_memory_exceeds_tcp_mem_limit".to_string());
        }
        if s.send_buffer_bytes < bdp {
            limits.push("send_buffer_below_bandwidth_delay_product".to_string());
        }
        if s.receive_buffer_bytes < bdp {
            limits.push("receive_buffer_below_bandwidth_delay_product".to_string());
        }
        let concurrency = bound.checked_div(per_socket).unwrap_or(0);
        scenarios.push(ScenarioReport {
            name: s.name.clone(),
            feasible: limits.is_empty(),
            limiting_constraints: limits,
            requested_socket_memory_bytes: requested,
            kernel_socket_memory_bound_bytes: socket_bound,
            tcp_memory_bound_bytes: tcp_bound,
            memory_pressure_percent: percent(requested, tcp_bound),
            bdp_bytes: bdp,
            burst_duration_millis: burst_duration,
            feasible_concurrency: concurrency,
        });
    }
    scenarios.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Report { assumptions: vec!["BDP is target_bits_per_second * RTT_millis / 8000, rounded up to whole bytes".into(), "Socket memory is configured send plus receive buffer bytes per connection; kernel accounting overhead is excluded".into(), "tcp_mem is modeled as pages times page_size_bytes and is a global upper bound".into(), "Burst duration assumes constant target bit rate and does not model pacing or application stalls".into()], scenarios })
}
fn mul_div_ceil(a: u64, b: u64, d: u64) -> Result<u64, String> {
    let n = (a as u128)
        .checked_mul(b as u128)
        .ok_or("calculation overflow")?;
    let v = n.checked_add(d as u128 - 1).ok_or("calculation overflow")? / (d as u128);
    u64::try_from(v).map_err(|_| "calculation exceeds u64".into())
}
fn percent(n: u64, d: u64) -> u64 {
    ((n as u128 * 100) / d as u128).min(u64::MAX as u128) as u64
}
fn validate(i: &Input) -> Result<(), String> {
    let l = &i.limits;
    if i.scenarios.is_empty()
        || l.page_size_bytes == 0
        || l.tcp_mem_pages == 0
        || l.tcp_rmem_max_bytes == 0
        || l.tcp_wmem_max_bytes == 0
        || l.rmem_max_bytes == 0
        || l.wmem_max_bytes == 0
    {
        return Err("limits and scenarios must be nonzero".into());
    }
    let mut names = std::collections::BTreeSet::new();
    for s in &i.scenarios {
        if s.name.is_empty()
            || !names.insert(&s.name)
            || s.connections == 0
            || s.target_bits_per_second == 0
            || s.rtt_millis == 0
            || s.send_buffer_bytes == 0
            || s.receive_buffer_bytes == 0
        {
            return Err(
                "scenario names must be unique and rates, RTT, connections, and buffers positive"
                    .into(),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Input {
        Input {
            limits: Limits {
                tcp_rmem_max_bytes: 1_000_000,
                tcp_wmem_max_bytes: 1_000_000,
                rmem_max_bytes: 1_000_000,
                wmem_max_bytes: 1_000_000,
                tcp_mem_pages: 1_000,
                page_size_bytes: 4_096,
            },
            scenarios: vec![Scenario {
                name: "known".into(),
                connections: 1,
                target_bits_per_second: 800_000_000,
                rtt_millis: 10,
                send_buffer_bytes: 1_000_000,
                receive_buffer_bytes: 1_000_000,
                burst_bits: 80_000_000,
            }],
        }
    }

    #[test]
    fn rounds_bdp_and_burst_up_to_whole_units() {
        let mut i = input();
        i.scenarios[0].target_bits_per_second = 1;
        i.scenarios[0].rtt_millis = 1;
        i.scenarios[0].burst_bits = 1;
        let r = plan(&i).unwrap();
        assert_eq!(r.scenarios[0].bdp_bytes, 1);
        assert_eq!(r.scenarios[0].burst_duration_millis, 1_000);

        let mut i = input();
        i.scenarios[0].target_bits_per_second = 800_000_001;
        i.scenarios[0].rtt_millis = 1;
        i.scenarios[0].burst_bits = 1;
        let r = plan(&i).unwrap();
        assert_eq!(r.scenarios[0].bdp_bytes, 100_001);
        assert_eq!(r.scenarios[0].burst_duration_millis, 1);
    }

    #[test]
    fn detects_arithmetic_overflow_and_invalid_inputs() {
        let mut i = input();
        i.limits.tcp_mem_pages = u64::MAX;
        assert_eq!(plan(&i).unwrap_err(), "tcp memory bound overflow");

        let mut i = input();
        i.scenarios[0].connections = u64::MAX;
        assert_eq!(plan(&i).unwrap_err(), "requested socket memory overflow");

        let mut i = input();
        i.scenarios[0].target_bits_per_second = u64::MAX;
        i.scenarios[0].rtt_millis = u64::MAX;
        assert_eq!(plan(&i).unwrap_err(), "calculation exceeds u64");

        let mut i = input();
        i.scenarios[0].connections = 0;
        assert!(plan(&i).unwrap_err().contains("connections"));
    }

    #[test]
    fn applies_linux_caps_and_global_tcp_memory_bound() {
        let mut i = input();
        i.limits.tcp_wmem_max_bytes = 300_000;
        i.limits.wmem_max_bytes = 250_000;
        i.limits.tcp_rmem_max_bytes = 400_000;
        i.limits.rmem_max_bytes = 350_000;
        i.limits.tcp_mem_pages = 100;
        i.scenarios[0].send_buffer_bytes = 500_000;
        i.scenarios[0].receive_buffer_bytes = 600_000;
        i.scenarios[0].connections = 2;
        let r = plan(&i).unwrap();
        let s = &r.scenarios[0];
        assert_eq!(s.kernel_socket_memory_bound_bytes, 1_200_000);
        assert_eq!(s.tcp_memory_bound_bytes, 409_600);
        assert_eq!(s.memory_pressure_percent, 537);
        assert_eq!(s.feasible_concurrency, 0);
        assert_eq!(
            s.limiting_constraints,
            vec![
                "send_buffer_exceeds_kernel_cap",
                "receive_buffer_exceeds_kernel_cap",
                "requested_memory_exceeds_tcp_mem_limit",
                "send_buffer_below_bandwidth_delay_product",
                "receive_buffer_below_bandwidth_delay_product",
            ]
        );
    }

    #[test]
    fn reports_bdp_limits_separately_from_memory_limits() {
        let mut i = input();
        i.scenarios[0].send_buffer_bytes = 999_999;
        i.scenarios[0].receive_buffer_bytes = 999_998;
        let r = plan(&i).unwrap();
        let s = &r.scenarios[0];
        assert!(!s.feasible);
        assert_eq!(
            s.limiting_constraints,
            vec![
                "send_buffer_below_bandwidth_delay_product",
                "receive_buffer_below_bandwidth_delay_product",
            ]
        );
    }

    #[test]
    fn workload_fixture_covers_throughput_latency_and_bursts() {
        let data = include_str!("../fixtures/workloads.json");
        let i: Input = serde_json::from_str(data).unwrap();
        let r = plan(&i).unwrap();
        assert_eq!(
            r.scenarios
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            vec!["bursty", "high-latency", "high-throughput"]
        );
        assert!(r.scenarios.iter().all(|s| !s.feasible));
        assert!(r
            .scenarios
            .iter()
            .all(|s| s.limiting_constraints == ["requested_memory_exceeds_tcp_mem_limit"]));
        let by_name = |name: &str| r.scenarios.iter().find(|s| s.name == name).unwrap();
        assert_eq!(by_name("high-throughput").bdp_bytes, 2_500_000);
        assert_eq!(by_name("high-latency").bdp_bytes, 10_000_000);
        assert_eq!(by_name("bursty").burst_duration_millis, 5_000);
    }
}
