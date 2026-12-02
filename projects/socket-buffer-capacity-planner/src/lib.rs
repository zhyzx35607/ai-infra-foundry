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
    let tcp_bound = l.tcp_mem_pages.checked_mul(l.page_size_bytes).ok_or("tcp memory bound overflow")?;
    let mut scenarios = Vec::new();
    for s in &input.scenarios {
        let per_socket = s.send_buffer_bytes.checked_add(s.receive_buffer_bytes).ok_or("per socket memory overflow")?;
        let requested = per_socket.checked_mul(s.connections).ok_or("requested socket memory overflow")?;
        let bdp = mul_div_ceil(s.target_bits_per_second, s.rtt_millis, 8_000)?;
        let burst_duration = if s.target_bits_per_second == 0 { 0 } else { mul_div_ceil(s.burst_bits, 1_000, s.target_bits_per_second)? };
        let per_conn_bound = l.tcp_wmem_max_bytes.min(l.wmem_max_bytes).checked_add(l.tcp_rmem_max_bytes.min(l.rmem_max_bytes)).ok_or("kernel bound overflow")?;
        let socket_bound = per_conn_bound.checked_mul(s.connections).ok_or("kernel socket bound overflow")?;
        let bound = socket_bound.min(tcp_bound);
        let mut limits = Vec::new();
        if s.send_buffer_bytes > l.tcp_wmem_max_bytes || s.send_buffer_bytes > l.wmem_max_bytes { limits.push("send_buffer_exceeds_kernel_cap".to_string()); }
        if s.receive_buffer_bytes > l.tcp_rmem_max_bytes || s.receive_buffer_bytes > l.rmem_max_bytes { limits.push("receive_buffer_exceeds_kernel_cap".to_string()); }
        if requested > tcp_bound { limits.push("requested_memory_exceeds_tcp_mem_limit".to_string()); }
        if s.send_buffer_bytes < bdp { limits.push("send_buffer_below_bandwidth_delay_product".to_string()); }
        if s.receive_buffer_bytes < bdp { limits.push("receive_buffer_below_bandwidth_delay_product".to_string()); }
        let concurrency = bound.checked_div(per_socket).unwrap_or(0);
        scenarios.push(ScenarioReport { name:s.name.clone(), feasible:limits.is_empty(), limiting_constraints:limits, requested_socket_memory_bytes:requested, kernel_socket_memory_bound_bytes:socket_bound, tcp_memory_bound_bytes:tcp_bound, memory_pressure_percent:percent(requested, tcp_bound), bdp_bytes:bdp, burst_duration_millis:burst_duration, feasible_concurrency:concurrency });
    }
    scenarios.sort_by(|a,b| a.name.cmp(&b.name));
    Ok(Report { assumptions: vec!["BDP is target_bits_per_second * RTT_millis / 8000, rounded up to whole bytes".into(), "Socket memory is configured send plus receive buffer bytes per connection; kernel accounting overhead is excluded".into(), "tcp_mem is modeled as pages times page_size_bytes and is a global upper bound".into(), "Burst duration assumes constant target bit rate and does not model pacing or application stalls".into()], scenarios })
}
fn mul_div_ceil(a:u64,b:u64,d:u64)->Result<u64,String>{let n=(a as u128).checked_mul(b as u128).ok_or("calculation overflow")?; let v=n.checked_add(d as u128-1).ok_or("calculation overflow")?/(d as u128); u64::try_from(v).map_err(|_|"calculation exceeds u64".into())}
fn percent(n:u64,d:u64)->u64 { ((n as u128 * 100) / d as u128).min(u64::MAX as u128) as u64 }
fn validate(i:&Input)->Result<(),String>{let l=&i.limits;if i.scenarios.is_empty()||l.page_size_bytes==0||l.tcp_mem_pages==0||l.tcp_rmem_max_bytes==0||l.tcp_wmem_max_bytes==0||l.rmem_max_bytes==0||l.wmem_max_bytes==0{return Err("limits and scenarios must be nonzero".into())}let mut names=std::collections::BTreeSet::new();for s in &i.scenarios{if s.name.is_empty()||!names.insert(&s.name)||s.connections==0||s.target_bits_per_second==0||s.rtt_millis==0||s.send_buffer_bytes==0||s.receive_buffer_bytes==0{return Err("scenario names must be unique and rates, RTT, connections, and buffers positive".into())}} Ok(())}

#[cfg(test)] mod tests { use super::*; fn input()->Input{Input{limits:Limits{tcp_rmem_max_bytes:1_000_000,tcp_wmem_max_bytes:1_000_000,rmem_max_bytes:1_000_000,wmem_max_bytes:1_000_000,tcp_mem_pages:1000,page_size_bytes:4096},scenarios:vec![Scenario{name:"known".into(),connections:1,target_bits_per_second:800_000_000,rtt_millis:10,send_buffer_bytes:1_000_000,receive_buffer_bytes:1_000_000,burst_bits:80_000_000}]}} #[test]fn known_bdp_and_burst(){let r=plan(&input()).unwrap();assert_eq!(r.scenarios[0].bdp_bytes,1_000_000);assert_eq!(r.scenarios[0].burst_duration_millis,100);} #[test]fn reports_global_infeasibility(){let mut i=input();i.scenarios[0].connections=3;let r=plan(&i).unwrap();assert!(!r.scenarios[0].feasible);assert!(r.scenarios[0].limiting_constraints.iter().any(|x|x=="requested_memory_exceeds_tcp_mem_limit"));}}
