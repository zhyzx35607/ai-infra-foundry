use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub severity: String,
    pub code: String,
    pub message: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Service {
    pub depends_on: BTreeMap<String, Condition>,
    pub healthcheck: Option<Healthcheck>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    ServiceStarted,
    ServiceHealthy,
    ServiceCompletedSuccessfully,
}

#[derive(Debug, Clone)]
pub struct Healthcheck {
    pub test: Vec<String>,
    pub interval_seconds: u64,
    pub timeout_seconds: u64,
    pub retries: u64,
    pub start_period_seconds: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub valid: bool,
    pub startup_batches: Vec<Vec<StartupStep>>,
    pub stop_order: Vec<String>,
    pub findings: Vec<OutputFinding>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StartupStep {
    pub service: String,
    pub readiness_gate: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutputFinding {
    pub severity: String,
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Default)]
pub struct Manifest {
    pub services: BTreeMap<String, Service>,
    pub findings: Vec<Finding>,
}

impl Manifest {
    pub fn parse(input: &str, variables: &BTreeMap<String, String>) -> Self {
        let mut manifest = Self::default();
        let lines: Vec<(usize, usize, String)> = input
            .lines()
            .enumerate()
            .filter_map(|(index, raw)| {
                let uncommented = strip_comment(raw);
                let line = interpolate(uncommented, variables, &mut manifest.findings, index + 1);
                let line = line.trim_end();
                if line.trim().is_empty() {
                    None
                } else {
                    Some((
                        index + 1,
                        line.len() - line.trim_start().len(),
                        line.trim().to_string(),
                    ))
                }
            })
            .collect();
        let mut in_services = false;
        let mut current_service: Option<String> = None;
        let mut current_dependency: Option<String> = None;
        let mut section: Option<String> = None;
        let mut health: Option<Healthcheck> = None;
        let mut service_health: BTreeMap<String, Option<Healthcheck>> = BTreeMap::new();
        let mut index = 0;
        while index < lines.len() {
            let (line_no, indent, line) = &lines[index];
            let value = line.trim();
            if *indent == 0 {
                if let Some((key, _)) = value.split_once(':') {
                    in_services = key == "services";
                    current_service = None;
                    section = None;
                    if !in_services && key != "version" {
                        manifest.warn(
                            "unsupported_top_level",
                            format!("unsupported top-level field '{key}'"),
                            Some(*line_no),
                        );
                    }
                }
                index += 1;
                continue;
            }
            if !in_services {
                index += 1;
                continue;
            }
            if *indent == 2 {
                if let Some(name) = value.strip_suffix(':') {
                    let name = name.trim().to_string();
                    manifest.services.entry(name.clone()).or_default();
                    current_service = Some(name.clone());
                    section = None;
                    health = None;
                    service_health.insert(name, None);
                    current_dependency = None;
                } else {
                    manifest.warn(
                        "invalid_service",
                        "expected a service mapping".into(),
                        Some(*line_no),
                    );
                }
                index += 1;
                continue;
            }
            let Some(service_name) = current_service.clone() else {
                manifest.warn(
                    "orphan_field",
                    "field appears outside a service".into(),
                    Some(*line_no),
                );
                index += 1;
                continue;
            };
            if *indent == 4 {
                let (key, raw_value) = split_field(value);
                section = match key {
                    "depends_on" => Some("depends_on".into()),
                    "healthcheck" => {
                        health = Some(Healthcheck {
                            test: Vec::new(),
                            interval_seconds: 30,
                            timeout_seconds: 30,
                            retries: 3,
                            start_period_seconds: 0,
                        });
                        service_health.insert(service_name.clone(), health.clone());
                        Some("healthcheck".into())
                    }
                    "image" | "build" | "command" | "entrypoint" | "environment" | "ports"
                    | "volumes" | "networks" | "restart" | "profiles" | "container_name"
                    | "working_dir" | "user" | "init" | "stdin_open" | "tty" | "labels"
                    | "logging" | "deploy" | "secrets" | "configs" | "expose" | "tmpfs"
                    | "read_only" | "hostname" | "domainname" | "extra_hosts" | "ulimits"
                    | "cap_add" | "cap_drop" | "security_opt" | "stop_grace_period"
                    | "stop_signal" | "mem_limit" | "cpus" | "platform" | "pull_policy" => None,
                    _ => {
                        manifest.warn(
                            "unsupported_service_field",
                            format!("unsupported service field '{key}'"),
                            Some(*line_no),
                        );
                        None
                    }
                };
                if key == "healthcheck" && raw_value.contains("disable: true") {
                    health = None;
                    service_health.insert(service_name.clone(), None);
                }
                if key == "depends_on" && raw_value.starts_with('[') {
                    let deps = raw_value.trim_matches(['[', ']']);
                    for dep in deps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        let expanded =
                            interpolate(dep, variables, &mut manifest.findings, *line_no);
                        manifest
                            .services
                            .get_mut(&service_name)
                            .unwrap()
                            .depends_on
                            .insert(expanded, Condition::ServiceStarted);
                    }
                }
                if key == "healthcheck" && raw_value.contains("disable: true") {
                    health = None;
                    service_health.insert(service_name.clone(), None);
                }
                if !raw_value.is_empty()
                    && key == "depends_on"
                    && raw_value != "[]"
                    && !raw_value.starts_with('[')
                {
                    // Nested mappings and sequences are parsed on following lines.
                }
                index += 1;
                continue;
            }
            match section.as_deref() {
                Some("depends_on") => {
                    let is_sequence = value.starts_with("- ");
                    let item = value.strip_prefix("- ").unwrap_or(value);
                    let (dep_raw, raw_condition) = split_field(item);
                    if !dep_raw.is_empty() {
                        let dep = dep_raw;
                        let dep = unquote(dep.trim());
                        let condition_text = raw_condition.trim();
                        let condition = Condition::ServiceStarted;
                        if condition_text.is_empty() && is_sequence {
                            let expanded =
                                interpolate(dep, variables, &mut manifest.findings, *line_no);
                            manifest
                                .services
                                .get_mut(&service_name)
                                .unwrap()
                                .depends_on
                                .insert(expanded, condition);
                            current_dependency = None;
                        } else if condition_text.is_empty() && !is_sequence {
                            let dep_name = dep.trim_end_matches(':');
                            let expanded = interpolate(
                                dep_name.trim(),
                                variables,
                                &mut manifest.findings,
                                *line_no,
                            );
                            manifest
                                .services
                                .get_mut(&service_name)
                                .unwrap()
                                .depends_on
                                .insert(expanded.clone(), Condition::ServiceStarted);
                            current_dependency = Some(expanded);
                        } else if dep == "condition" {
                            if let Some(target_name) = &current_dependency {
                                let (condition, invalid) = match unquote(condition_text) {
                                    "service_started" => (Condition::ServiceStarted, None),
                                    "service_healthy" => (Condition::ServiceHealthy, None),
                                    "service_completed_successfully" => {
                                        (Condition::ServiceCompletedSuccessfully, None)
                                    }
                                    other => (Condition::ServiceStarted, Some(other.to_string())),
                                };
                                if let Some(last) = manifest
                                    .services
                                    .get_mut(&service_name)
                                    .unwrap()
                                    .depends_on
                                    .get_mut(target_name)
                                {
                                    *last = condition;
                                }
                                if let Some(other) = invalid {
                                    manifest.warn(
                                        "invalid_condition",
                                        format!("unknown dependency condition '{other}'"),
                                        Some(*line_no),
                                    );
                                }
                            } else {
                                manifest.warn(
                                    "invalid_dependency_mapping",
                                    "condition has no preceding dependency".into(),
                                    Some(*line_no),
                                );
                            }
                        }
                    }
                }
                Some("healthcheck") => {
                    if let Some(ref mut h) = health {
                        let (key, raw) = split_field(value);
                        match key {
                            "test" => h.test = parse_list(raw, &lines, &mut index),
                            "interval" => h.interval_seconds = duration_seconds(raw).unwrap_or(0),
                            "timeout" => h.timeout_seconds = duration_seconds(raw).unwrap_or(0),
                            "retries" => h.retries = raw.parse().unwrap_or(0),
                            "start_period" => {
                                h.start_period_seconds = duration_seconds(raw).unwrap_or(0)
                            }
                            "start_interval" => manifest.warn(
                                "unsupported_healthcheck_field",
                                "start_interval is outside the supported Compose subset".into(),
                                Some(*line_no),
                            ),
                            _ => manifest.warn(
                                "unsupported_healthcheck_field",
                                format!("unsupported healthcheck field '{key}'"),
                                Some(*line_no),
                            ),
                        }
                        service_health.insert(service_name.clone(), Some(h.clone()));
                    }
                }
                _ => {}
            }
            index += 1;
        }
        for (name, svc) in &mut manifest.services {
            svc.healthcheck = service_health.remove(name).flatten();
            if let Some(h) = &svc.healthcheck {
                if h.test.is_empty() {
                    manifest.findings.push(Finding {
                        severity: "error".into(),
                        code: "missing_healthcheck_test".into(),
                        message: format!("service '{name}' healthcheck requires a test"),
                        path: None,
                    });
                }
                if h.interval_seconds == 0 || h.timeout_seconds == 0 || h.retries == 0 {
                    manifest.findings.push(Finding {
                        severity: "error".into(),
                        code: "invalid_healthcheck".into(),
                        message: format!(
                            "service '{name}' healthcheck durations and retries must be positive"
                        ),
                        path: None,
                    });
                }
            }
        }
        manifest
    }

    fn warn(&mut self, code: &str, message: String, line: Option<usize>) {
        self.findings.push(Finding {
            severity: "warning".into(),
            code: code.into(),
            message,
            path: line.map(|n| format!("line {n}")),
        });
    }

    pub fn plan(&self) -> Plan {
        let mut findings = self
            .findings
            .iter()
            .map(|f| OutputFinding {
                severity: f.severity.clone(),
                code: f.code.clone(),
                message: f.message.clone(),
                path: f.path.clone(),
            })
            .collect::<Vec<_>>();
        let names: BTreeSet<String> = self.services.keys().cloned().collect();
        let mut edges: BTreeMap<String, BTreeSet<String>> =
            names.iter().map(|n| (n.clone(), BTreeSet::new())).collect();
        for (service, spec) in &self.services {
            for (dep, condition) in &spec.depends_on {
                if !names.contains(dep) {
                    findings.push(OutputFinding {
                        severity: "error".into(),
                        code: "unsatisfied_dependency".into(),
                        message: format!(
                            "service '{service}' depends on undefined service '{dep}'"
                        ),
                        path: None,
                    });
                } else {
                    edges
                        .entry(dep.clone())
                        .or_default()
                        .insert(service.clone());
                    if *condition == Condition::ServiceHealthy
                        && self
                            .services
                            .get(dep)
                            .and_then(|s| s.healthcheck.as_ref())
                            .is_none()
                    {
                        findings.push(OutputFinding { severity: "error".into(), code: "impossible_health_gate".into(), message: format!("service '{service}' requires '{dep}' to be healthy but it has no enabled healthcheck"), path: None });
                    }
                }
            }
        }
        let mut remaining = names.clone();
        let mut batches = Vec::new();
        while !remaining.is_empty() {
            let batch: Vec<String> = remaining
                .iter()
                .filter(|name| {
                    self.services
                        .get(*name)
                        .map(|s| s.depends_on.keys().all(|dep| !remaining.contains(dep)))
                        .unwrap_or(true)
                })
                .cloned()
                .collect();
            if batch.is_empty() {
                let cycle = cycle_path(&remaining, &self.services);
                findings.push(OutputFinding {
                    severity: "error".into(),
                    code: "dependency_cycle".into(),
                    message: format!("dependency cycle: {}", cycle.join(" -> ")),
                    path: None,
                });
                break;
            }
            let mut steps = Vec::new();
            for service in &batch {
                let gate = self
                    .services
                    .get(service)
                    .map(|s| {
                        if s.depends_on
                            .values()
                            .any(|c| *c == Condition::ServiceHealthy)
                        {
                            "all dependencies ready, including health checks".to_string()
                        } else if s
                            .depends_on
                            .values()
                            .any(|c| *c == Condition::ServiceCompletedSuccessfully)
                        {
                            "dependencies completed successfully".to_string()
                        } else if !s.depends_on.is_empty() {
                            "dependencies started".to_string()
                        } else {
                            "process started".to_string()
                        }
                    })
                    .unwrap_or_else(|| "process started".into());
                let gate = if self
                    .services
                    .get(service)
                    .and_then(|s| s.healthcheck.as_ref())
                    .is_some()
                {
                    format!("{gate}; own healthcheck passes")
                } else {
                    gate
                };
                steps.push(StartupStep {
                    service: service.clone(),
                    readiness_gate: gate,
                });
                remaining.remove(service);
            }
            batches.push(steps);
        }
        let mut stop_order = Vec::new();
        for batch in batches.iter().rev() {
            for step in batch.iter().rev() {
                stop_order.push(step.service.clone());
            }
        }
        let valid = !findings.iter().any(|f| f.severity == "error");
        Plan {
            valid,
            startup_batches: batches,
            stop_order,
            findings,
        }
    }
}

fn cycle_path(remaining: &BTreeSet<String>, services: &BTreeMap<String, Service>) -> Vec<String> {
    fn visit(
        node: &str,
        services: &BTreeMap<String, Service>,
        active: &mut Vec<String>,
        done: &mut BTreeSet<String>,
    ) -> Option<Vec<String>> {
        if let Some(position) = active.iter().position(|n| n == node) {
            let mut path = active[position..].to_vec();
            path.push(node.to_string());
            return Some(path);
        }
        if done.contains(node) {
            return None;
        }
        active.push(node.to_string());
        if let Some(spec) = services.get(node) {
            for dep in spec.depends_on.keys() {
                if let Some(path) = visit(dep, services, active, done) {
                    return Some(path);
                }
            }
        }
        active.pop();
        done.insert(node.to_string());
        None
    }
    let mut done = BTreeSet::new();
    for node in remaining {
        if let Some(path) = visit(node, services, &mut Vec::new(), &mut done) {
            return path;
        }
    }
    remaining.iter().cloned().collect()
}

fn interpolate(
    value: &str,
    vars: &BTreeMap<String, String>,
    findings: &mut Vec<Finding>,
    line: usize,
) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            findings.push(Finding {
                severity: "error".into(),
                code: "interpolation_syntax".into(),
                message: "unterminated variable interpolation".into(),
                path: Some(format!("line {line}")),
            });
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = &after[..end];
        let (name, default) = expr
            .split_once(":-")
            .map(|(a, b)| (a, Some(b)))
            .unwrap_or((expr, None));
        if !valid_var(name) {
            findings.push(Finding {
                severity: "error".into(),
                code: "interpolation_syntax".into(),
                message: format!("unsupported interpolation expression '${{{expr}}}'"),
                path: Some(format!("line {line}")),
            });
            out.push_str(&rest[start..start + end + 3]);
        } else if let Some(value) = vars
            .get(name)
            .filter(|v| !v.is_empty())
            .map(String::as_str)
            .or(default)
        {
            out.push_str(value);
        } else {
            findings.push(Finding {
                severity: "error".into(),
                code: "missing_variable".into(),
                message: format!("variable '{name}' has no value and no nonempty default"),
                path: Some(format!("line {line}")),
            });
            out.push_str(&rest[start..start + end + 3]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}
fn valid_var(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}
fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote == Some('"') {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch == '#'
            && (index == 0
                || line[..index]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace))
        {
            return &line[..index];
        }
    }
    line
}
fn split_field(value: &str) -> (&str, &str) {
    value
        .split_once(':')
        .map(|(k, v)| (k.trim(), v.trim()))
        .unwrap_or((value.trim(), ""))
}
fn unquote(value: &str) -> &str {
    value.trim().trim_matches(['\'', '"'])
}
fn parse_list(raw: &str, lines: &[(usize, usize, String)], index: &mut usize) -> Vec<String> {
    if raw.starts_with('[') {
        return raw
            .trim_matches(['[', ']'])
            .split(',')
            .map(|x| unquote(x.trim()).to_string())
            .filter(|x| !x.is_empty())
            .collect();
    }
    let mut items = Vec::new();
    if !raw.is_empty() {
        items.push(unquote(raw).to_string());
    }
    let base_indent = lines[*index].1;
    let mut next = *index + 1;
    while next < lines.len()
        && lines[next].1 > base_indent
        && lines[next].2.trim_start().starts_with('-')
    {
        items.push(unquote(lines[next].2.trim().trim_start_matches('-').trim()).to_string());
        next += 1;
    }
    *index = next.saturating_sub(1);
    items
}
fn duration_seconds(raw: &str) -> Option<u64> {
    let value = unquote(raw);
    let (number, unit) = value.split_at(value.find(|c: char| !c.is_ascii_digit())?);
    let n = number.parse::<u64>().ok()?;
    Some(match unit {
        "s" => n,
        "m" => n.checked_mul(60)?,
        "h" => n.checked_mul(3600)?,
        _ => return None,
    })
}
