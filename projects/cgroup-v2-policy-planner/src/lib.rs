use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_FILE_BYTES: usize = 64 * 1024;
pub const MAX_LINES: usize = 4096;
pub const MAX_LINE_BYTES: usize = 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Fixture {
    pub id: String,
    pub state: BTreeMap<String, String>,
    pub request: Request,
    #[serde(default)]
    pub controllers: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Request {
    pub memory_max: Option<u64>,
    pub memory_high: Option<u64>,
    pub cpu_quota: Option<u64>,
    pub cpu_period: Option<u64>,
    pub cpu_weight: Option<u64>,
    #[serde(default)]
    pub io_weights: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub field: String,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub sequence: usize,
    pub file: String,
    pub value: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub feasible: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub explanations: Vec<String>,
    pub actions: Vec<Action>,
    pub rollback_considerations: Vec<String>,
}

#[derive(Default)]
struct Parsed {
    memory_max: Option<Option<u64>>,
    memory_high: Option<Option<u64>>,
    cpu_max: Option<(Option<u64>, Option<u64>)>,
    cpu_weight: Option<u64>,
    io_weight: Option<BTreeMap<String, u64>>,
    memory_current: Option<u64>,
    cpu_stat_usage: Option<u64>,
}

fn diagnostic(out: &mut Vec<Diagnostic>, field: &str, kind: &str, message: impl Into<String>) {
    out.push(Diagnostic {
        field: field.into(),
        kind: kind.into(),
        message: message.into(),
    });
}

fn bounded<'a>(name: &str, raw: &'a str, out: &mut Vec<Diagnostic>) -> Option<&'a str> {
    if raw.len() > MAX_FILE_BYTES {
        diagnostic(
            out,
            name,
            "too_large",
            format!("file exceeds {MAX_FILE_BYTES} bytes"),
        );
        return None;
    }
    if raw.lines().count() > MAX_LINES {
        diagnostic(
            out,
            name,
            "too_many_lines",
            format!("file exceeds {MAX_LINES} lines"),
        );
        return None;
    }
    if raw.lines().any(|line| line.len() > MAX_LINE_BYTES) {
        diagnostic(
            out,
            name,
            "line_too_long",
            format!("a line exceeds {MAX_LINE_BYTES} bytes"),
        );
        return None;
    }
    Some(raw)
}

fn parse_limit(raw: &str) -> Result<Option<u64>, String> {
    if raw.trim() == "max" {
        return Ok(None);
    }
    raw.trim()
        .parse::<u64>()
        .map(Some)
        .map_err(|_| format!("expected unsigned integer or max, found {:?}", raw.trim()))
}

fn read_state(f: &Fixture, out: &mut Vec<Diagnostic>) -> Parsed {
    let mut p = Parsed::default();
    for (key, value) in &f.state {
        let Some(raw) = bounded(key, value, out) else {
            continue;
        };
        match key.as_str() {
            "memory.max" | "memory.high" => match parse_limit(raw) {
                Ok(v) => {
                    if key == "memory.max" {
                        p.memory_max = Some(v)
                    } else {
                        p.memory_high = Some(v)
                    }
                }
                Err(e) => diagnostic(out, key, "malformed", e),
            },
            "memory.current" => match raw.trim().parse::<u64>() {
                Ok(v) => p.memory_current = Some(v),
                Err(_) => diagnostic(out, key, "malformed", "expected unsigned integer"),
            },
            "cpu.max" => {
                let fields: Vec<_> = raw.split_whitespace().collect();
                if fields.len() != 2 {
                    diagnostic(out, key, "malformed", "expected quota period or max period");
                    continue;
                }
                match (parse_limit(fields[0]), fields[1].parse::<u64>()) {
                    (Ok(q), Ok(period)) if period > 0 => p.cpu_max = Some((q, Some(period))),
                    _ => diagnostic(
                        out,
                        key,
                        "malformed",
                        "quota must be max or unsigned integer and period must be positive",
                    ),
                }
            }
            "cpu.weight" => match raw.trim().parse::<u64>() {
                Ok(v @ 1..=10000) => p.cpu_weight = Some(v),
                _ => diagnostic(out, key, "malformed", "expected integer in range 1..=10000"),
            },
            "io.weight" => {
                let mut devices = BTreeMap::new();
                let mut bad = false;
                for line in raw
                    .lines()
                    .filter(|l| !l.trim().is_empty() && *l != "default 100")
                {
                    let fields: Vec<_> = line.split_whitespace().collect();
                    if fields.len() != 2 || fields[0].split_once(':').is_none() {
                        bad = true;
                        break;
                    }
                    match fields[1].parse::<u64>() {
                        Ok(v @ 1..=10000) => {
                            devices.insert(fields[0].to_owned(), v);
                        }
                        _ => {
                            bad = true;
                            break;
                        }
                    }
                }
                if bad {
                    diagnostic(
                        out,
                        key,
                        "malformed",
                        "expected device major:minor and weight in range 1..=10000 per line",
                    );
                } else {
                    p.io_weight = Some(devices);
                }
            }
            "cpu.stat" => {
                let mut usage = None;
                let mut bad = false;
                for line in raw.lines() {
                    let fields: Vec<_> = line.split_whitespace().collect();
                    if fields.len() != 2 {
                        bad = true;
                        break;
                    }
                    if fields[0] == "usage_usec" {
                        match fields[1].parse::<u64>() {
                            Ok(v) => usage = Some(v),
                            Err(_) => bad = true,
                        }
                    }
                }
                if bad {
                    diagnostic(
                        out,
                        key,
                        "malformed",
                        "expected key and unsigned integer pairs",
                    );
                } else {
                    p.cpu_stat_usage = usage;
                }
            }
            _ => {}
        }
    }
    for name in [
        "memory.max",
        "memory.high",
        "memory.current",
        "cpu.max",
        "cpu.weight",
        "io.weight",
    ] {
        if !f.state.contains_key(name) {
            diagnostic(out, name, "missing", "state file was not provided");
        }
    }
    p
}

impl Fixture {
    pub fn plan(&self) -> Plan {
        let mut diagnostics = Vec::new();
        let mut explanations = Vec::new();
        let mut rollback = Vec::new();
        let p = read_state(self, &mut diagnostics);
        for controller in ["memory", "cpu", "io"] {
            if !self.controllers.iter().any(|c| c == controller)
                && request_uses(&self.request, controller)
            {
                diagnostic(
                    &mut diagnostics,
                    "cgroup.controllers",
                    "controller_unavailable",
                    format!("{controller} controller is not available"),
                );
            }
        }
        if let Some(target) = self.request.memory_max {
            if let Some(current) = p.memory_current {
                if target < current {
                    diagnostic(
                        &mut diagnostics,
                        "memory.max",
                        "infeasible",
                        format!("requested limit {target} is below current usage {current}"),
                    );
                }
            }
            explanations.push(format!("memory.max target is {target} bytes"));
        }
        if let Some(target) = self.request.memory_high {
            if let Some(max) = self.request.memory_max {
                if target > max {
                    diagnostic(
                        &mut diagnostics,
                        "memory.high",
                        "infeasible",
                        "memory.high cannot exceed requested memory.max",
                    );
                }
            }
        }
        if let Some(quota) = self.request.cpu_quota {
            let period = self.request.cpu_period.unwrap_or(100_000);
            if period == 0 {
                diagnostic(
                    &mut diagnostics,
                    "cpu.max",
                    "infeasible",
                    "CPU period must be positive",
                );
            }
            explanations.push(format!("CPU capacity is {quota}/{period} of one CPU"));
        } else if let Some(period) = self.request.cpu_period {
            diagnostic(
                &mut diagnostics,
                "cpu.max",
                "infeasible",
                format!("period {period} was requested without a quota"),
            );
        }
        if let Some(weight) = self.request.cpu_weight {
            if !(1..=10000).contains(&weight) {
                diagnostic(
                    &mut diagnostics,
                    "cpu.weight",
                    "infeasible",
                    "requested CPU weight must be in range 1..=10000",
                );
            }
        }
        for (device, weight) in &self.request.io_weights {
            if device.split_once(':').is_none() || !(1..=10000).contains(weight) {
                diagnostic(&mut diagnostics, "io.weight", "infeasible", format!("invalid device {device:?} or weight {weight}, expected major:minor and 1..=10000"));
                continue;
            }
            let _ = p.io_weight.as_ref().and_then(|m| m.get(device));
        }
        if !diagnostics.is_empty() {
            explanations.push("Review diagnostics before applying any action".into());
        }
        rollback.push("Record the original value of every file before applying; restore in reverse action order if an operator elects to roll back.".into());
        rollback.push("Memory reductions can fail while usage exceeds the target, and CPU/I/O controller availability depends on the cgroup hierarchy.".into());
        let planned = plan_actions(self, &p);
        let feasible = !diagnostics.iter().any(|d| {
            d.kind == "infeasible"
                || d.kind == "controller_unavailable"
                || d.kind == "malformed"
                || d.kind == "too_large"
                || d.kind == "too_many_lines"
                || d.kind == "line_too_long"
        });
        Plan {
            id: self.id.clone(),
            feasible,
            diagnostics,
            explanations,
            actions: planned,
            rollback_considerations: rollback,
        }
    }
}

fn request_uses(r: &Request, controller: &str) -> bool {
    match controller {
        "memory" => r.memory_max.is_some() || r.memory_high.is_some(),
        "cpu" => r.cpu_quota.is_some() || r.cpu_period.is_some() || r.cpu_weight.is_some(),
        "io" => !r.io_weights.is_empty(),
        _ => false,
    }
}

fn plan_actions(f: &Fixture, p: &Parsed) -> Vec<Action> {
    let mut rows: Vec<(u8, String, String, String)> = Vec::new();
    if let Some(v) = f.request.memory_max {
        if p.memory_max != Some(Some(v)) {
            let raise = p
                .memory_max
                .and_then(|x| x)
                .map(|old| v > old)
                .unwrap_or(true);
            rows.push((
                if raise { 0 } else { 2 },
                "memory.max".into(),
                v.to_string(),
                "apply requested hard memory limit".into(),
            ));
        }
    }
    if let Some(v) = f.request.memory_high {
        if p.memory_high != Some(Some(v)) {
            rows.push((
                1,
                "memory.high".into(),
                v.to_string(),
                "apply requested reclaim threshold".into(),
            ));
        }
    }
    if let Some(q) = f.request.cpu_quota {
        let period = f.request.cpu_period.unwrap_or(100_000);
        if period > 0 && p.cpu_max != Some((Some(q), Some(period))) {
            rows.push((
                3,
                "cpu.max".into(),
                format!("{q} {period}"),
                "apply quota and period atomically in one control-file write".into(),
            ));
        }
    }
    if let Some(v) = f.request.cpu_weight {
        if (1..=10000).contains(&v) && p.cpu_weight != Some(v) {
            rows.push((
                4,
                "cpu.weight".into(),
                v.to_string(),
                "set relative CPU share weight".into(),
            ));
        }
    }
    for (d, v) in &f.request.io_weights {
        if d.split_once(':').is_some()
            && (1..=10000).contains(v)
            && p.io_weight.as_ref().and_then(|m| m.get(d)) != Some(v)
        {
            rows.push((
                5,
                "io.weight".into(),
                format!("{d} {v}"),
                format!("set I/O weight for {d}"),
            ));
        }
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    rows.into_iter()
        .enumerate()
        .map(|(i, (_, file, value, reason))| Action {
            sequence: i + 1,
            file,
            value,
            reason,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Fixture {
        Fixture {
            id: "case".into(),
            controllers: vec!["memory".into(), "cpu".into(), "io".into()],
            state: [
                ("memory.max".into(), "max".into()),
                ("memory.high".into(), "max".into()),
                ("memory.current".into(), "100".into()),
                ("cpu.max".into(), "max 100000".into()),
                ("cpu.weight".into(), "100".into()),
                ("io.weight".into(), "default 100".into()),
            ]
            .into(),
            request: Request {
                memory_max: Some(1000),
                memory_high: Some(800),
                cpu_quota: Some(200000),
                cpu_period: Some(100000),
                cpu_weight: Some(200),
                io_weights: [("8:0".into(), 500)].into(),
            },
        }
    }
    #[test]
    fn feasible_plan_is_ordered_and_deterministic() {
        let f = fixture();
        let a = f.plan();
        assert!(a.feasible);
        assert_eq!(a.actions[0].file, "memory.max");
        assert_eq!(a.actions[1].file, "memory.high");
        assert_eq!(a, f.plan());
    }
    #[test]
    fn infeasible_and_missing_controller_are_explained() {
        let mut f = fixture();
        f.state.insert("memory.current".into(), "1200".into());
        f.controllers.clear();
        let p = f.plan();
        assert!(!p.feasible);
        assert!(p.diagnostics.iter().any(|d| d.kind == "infeasible"));
        assert!(p
            .diagnostics
            .iter()
            .any(|d| d.kind == "controller_unavailable"));
    }
    #[test]
    fn malformed_fields_are_reported() {
        let mut f = fixture();
        f.state.insert("cpu.max".into(), "bad".into());
        let p = f.plan();
        assert!(p
            .diagnostics
            .iter()
            .any(|d| d.field == "cpu.max" && d.kind == "malformed"));
    }
}
