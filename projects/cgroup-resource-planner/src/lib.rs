use serde::{Deserialize, Serialize};

const CPU_WEIGHT_MIN: u16 = 1;
const CPU_WEIGHT_MAX: u16 = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostCapacity {
    pub cpu_millis: u64,
    pub memory_bytes: u64,
    pub process_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workload {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub cpu_millis: u64,
    pub memory_bytes: u64,
    pub processes: u64,
    #[serde(default)]
    pub cpu_quota: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub host: HostCapacity,
    pub workloads: Vec<Workload>,
    #[serde(default)]
    pub parent_limits: Vec<ParentLimit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParentLimit {
    pub name: String,
    pub cpu_millis: Option<u64>,
    pub memory_bytes: Option<u64>,
    pub process_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub feasible: bool,
    pub allocations: Vec<Allocation>,
    pub diagnostics: Vec<Diagnostic>,
}

impl PartialEq for Plan {
    fn eq(&self, other: &Self) -> bool {
        serde_json::to_value(self).ok() == serde_json::to_value(other).ok()
    }
}
impl PartialEq for Allocation {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.cpu_weight == other.cpu_weight && self.cpu_max == other.cpu_max && self.memory_max == other.memory_max && self.pids_max == other.pids_max
    }
}
impl PartialEq for Diagnostic {
    fn eq(&self, other: &Self) -> bool { (&self.code, &self.subject, &self.message) == (&other.code, &other.subject, &other.message) }
}

#[derive(Debug, Clone, Serialize)]
pub struct Allocation {
    pub name: String,
    pub cpu_weight: u16,
    pub cpu_max: Option<String>,
    pub memory_max: u64,
    pub pids_max: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub code: String,
    pub subject: String,
    pub message: String,
}

fn diagnostic(ds: &mut Vec<Diagnostic>, code: &str, subject: &str, message: String) {
    ds.push(Diagnostic { code: code.into(), subject: subject.into(), message });
}

pub fn bytes_from_mib(mib: u64) -> Result<u64, String> {
    mib.checked_mul(1024 * 1024).ok_or_else(|| "MiB conversion overflow".into())
}

pub fn bytes_from_kib(kib: u64) -> Result<u64, String> {
    kib.checked_mul(1024).ok_or_else(|| "KiB conversion overflow".into())
}

pub fn plan(policy: &Policy) -> Plan {
    let mut diagnostics = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    if policy.host.cpu_millis == 0 || policy.host.memory_bytes == 0 || policy.host.process_count == 0 {
        diagnostic(&mut diagnostics, "invalid_host_capacity", "host", "host capacities must be positive".into());
    }
    for workload in &policy.workloads {
        if workload.name.trim().is_empty() || !names.insert(workload.name.clone()) {
            diagnostic(&mut diagnostics, "invalid_name", &workload.name, "workload name is empty or duplicated".into());
        }
        if workload.cpu_millis == 0 || workload.memory_bytes == 0 || workload.processes == 0 {
            diagnostic(&mut diagnostics, "invalid_range", &workload.name, "CPU, memory, and process limits must be positive".into());
        }
        if workload.parent.is_some() && !policy.parent_limits.iter().any(|p| Some(&p.name) == workload.parent.as_ref()) {
            diagnostic(&mut diagnostics, "unsupported_parent", &workload.name, "parent has no declared cgroup limit".into());
        }
    }
    let cpu_sum = policy.workloads.iter().try_fold(0u64, |sum, w| sum.checked_add(w.cpu_millis));
    let memory_sum = policy.workloads.iter().try_fold(0u64, |sum, w| sum.checked_add(w.memory_bytes));
    let pids_sum = policy.workloads.iter().try_fold(0u64, |sum, w| sum.checked_add(w.processes));
    for (value, capacity, key, label) in [
        (cpu_sum, policy.host.cpu_millis, "cpu_overcommit", "CPU"),
        (memory_sum, policy.host.memory_bytes, "memory_overcommit", "memory"),
        (pids_sum, policy.host.process_count, "process_overcommit", "process"),
    ] {
        match value {
            None => diagnostic(&mut diagnostics, "arithmetic_overflow", "host", format!("aggregate {label} demand overflows u64")),
            Some(total) if total > capacity => diagnostic(&mut diagnostics, key, "host", format!("aggregate {label} demand {total} exceeds capacity {capacity}")),
            _ => {}
        }
    }
    for parent in &policy.parent_limits {
        let children: Vec<_> = policy.workloads.iter().filter(|w| w.parent.as_deref() == Some(parent.name.as_str())).collect();
        for (limit, total, kind) in [
            (parent.cpu_millis, children.iter().try_fold(0u64, |sum, w| sum.checked_add(w.cpu_millis)), "CPU"),
            (parent.memory_bytes, children.iter().try_fold(0u64, |sum, w| sum.checked_add(w.memory_bytes)), "memory"),
            (parent.process_count, children.iter().try_fold(0u64, |sum, w| sum.checked_add(w.processes)), "process"),
        ] {
            if let (Some(limit), Some(total)) = (limit, total) {
                if total > limit { diagnostic(&mut diagnostics, "parent_limit_conflict", &parent.name, format!("child {kind} demand {total} exceeds parent ceiling {limit}")); }
            }
        }
    }
    for workload in &policy.workloads {
        if let Some(parent_name) = workload.parent.as_deref() {
            if let Some(parent) = policy.parent_limits.iter().find(|p| p.name == parent_name) {
                for (demand, ceiling, kind) in [
                    (workload.cpu_millis, parent.cpu_millis, "CPU"),
                    (workload.memory_bytes, parent.memory_bytes, "memory"),
                    (workload.processes, parent.process_count, "process"),
                ] {
                    if let Some(ceiling) = ceiling {
                        if demand > ceiling {
                            diagnostic(&mut diagnostics, "child_limit_conflict", &workload.name, format!("{kind} limit {demand} exceeds parent ceiling {ceiling}"));
                        }
                    }
                }
            }
        }
        if workload.cpu_quota && workload.cpu_millis > policy.host.cpu_millis {
            diagnostic(&mut diagnostics, "unsupported_setting", &workload.name, "CPU quota exceeds host CPU capacity".into());
        }
    }
    let total_cpu = cpu_sum.unwrap_or(0);
    let mut allocations: Vec<_> = policy.workloads.iter().map(|w| {
        let weight = if total_cpu == 0 { CPU_WEIGHT_MIN } else {
            ((u128::from(w.cpu_millis) * u128::from(CPU_WEIGHT_MAX) / u128::from(total_cpu)).max(u128::from(CPU_WEIGHT_MIN))).min(u128::from(CPU_WEIGHT_MAX)) as u16
        };
        let cpu_max = if w.cpu_quota {
            w.cpu_millis.checked_mul(100).map(|quota| format!("{quota} 100000"))
        } else { None };
        if w.cpu_quota && cpu_max.is_none() { diagnostic(&mut diagnostics, "arithmetic_overflow", &w.name, "CPU quota conversion overflows u64".into()); }
        Allocation { name: w.name.clone(), cpu_weight: weight, cpu_max, memory_max: w.memory_bytes, pids_max: w.processes }
    }).collect();
    allocations.sort_by(|a, b| a.name.cmp(&b.name));
    diagnostics.sort_by(|a, b| (&a.subject, &a.code, &a.message).cmp(&(&b.subject, &b.code, &b.message)));
    Plan { feasible: diagnostics.is_empty(), allocations, diagnostics }
}

pub fn synthetic_sweep() -> Vec<Plan> {
    [1u64, 2, 4, 8, 16].iter().map(|count| {
        let workloads = (0..*count).map(|i| Workload { name: format!("worker-{i:02}"), parent: None, cpu_millis: 500, memory_bytes: 256 * 1024 * 1024, processes: 32, cpu_quota: true }).collect::<Vec<_>>();
        plan(&Policy { host: HostCapacity { cpu_millis: 4000, memory_bytes: 4 * 1024 * 1024 * 1024, process_count: 256 }, workloads, parent_limits: vec![] })
    }).collect()
}

#[cfg(test)]
mod added_checks {
    use super::*;

    #[test]
    fn sorts_allocations_and_checks_quota_overflow() {
        let policy = Policy {
            host: HostCapacity { cpu_millis: u64::MAX, memory_bytes: 4096, process_count: 8 },
            workloads: vec![
                Workload { name: "z".into(), parent: None, cpu_millis: u64::MAX, memory_bytes: 1, processes: 1, cpu_quota: true },
                Workload { name: "a".into(), parent: None, cpu_millis: 1, memory_bytes: 1, processes: 1, cpu_quota: false },
            ], parent_limits: vec![],
        };
        let result = plan(&policy);
        assert_eq!(result.allocations[0].name, "a");
        assert!(result.diagnostics.iter().any(|item| item.code == "arithmetic_overflow"));
    }

    #[test]
    fn checked_memory_units_cover_kib_and_mib() {
        assert_eq!(bytes_from_kib(1).unwrap(), 1024);
        assert!(bytes_from_kib(u64::MAX).is_err());
        assert_eq!(bytes_from_mib(1).unwrap(), 1_048_576);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(workloads: Vec<Workload>) -> Policy {
        Policy { host: HostCapacity { cpu_millis: 2000, memory_bytes: 1024, process_count: 20 }, workloads, parent_limits: vec![] }
    }

    #[test]
    fn feasible_output_is_stable_and_parent_conflicts_are_reported() {
        let w = Workload { name: "api".into(), parent: None, cpu_millis: 1000, memory_bytes: 512, processes: 10, cpu_quota: true };
        let result = plan(&policy(vec![w.clone()]));
        assert!(result.feasible);
        assert_eq!(serde_json::to_string(&result).unwrap(), serde_json::to_string(&plan(&policy(vec![w]))).unwrap());
        let mut child = Workload { name: "child".into(), parent: Some("group".into()), cpu_millis: 1000, memory_bytes: 512, processes: 10, cpu_quota: false };
        let mut p = policy(vec![child.clone()]);
        p.parent_limits.push(ParentLimit { name: "group".into(), cpu_millis: Some(500), memory_bytes: None, process_count: None });
        child.cpu_millis = 1000;
        assert!(plan(&p).diagnostics.iter().any(|d| d.code == "parent_limit_conflict"));
    }

    #[test]
    fn catches_aggregate_demand_and_checked_unit_boundaries() {
        let w = Workload { name: "a".into(), parent: None, cpu_millis: 1500, memory_bytes: 600, processes: 11, cpu_quota: false };
        let p = policy(vec![w.clone(), Workload { name: "b".into(), ..w }]);
        assert!(!plan(&p).feasible);
        assert!(bytes_from_mib(u64::MAX).is_err());
        assert_eq!(bytes_from_mib(1).unwrap(), 1_048_576);
    }
}
