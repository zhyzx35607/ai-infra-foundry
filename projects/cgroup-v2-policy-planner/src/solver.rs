use crate::parser::{parse_state, ParsedState};
use crate::{Action, Diagnostic, Fixture, Plan};

const DEFAULT_CPU_PERIOD: u64 = 100_000;
const MIN_CPU_PERIOD: u64 = 1_000;
const MAX_CPU_PERIOD: u64 = 1_000_000;

pub(crate) fn plan(fixture: &Fixture) -> Plan {
    let mut diagnostics = Vec::new();
    let mut explanations = Vec::new();
    let parsed = parse_state(fixture, &mut diagnostics);

    check_controllers(fixture, &mut diagnostics);
    check_memory_constraints(fixture, &parsed, &mut diagnostics, &mut explanations);
    check_cpu_constraints(fixture, &mut diagnostics, &mut explanations);
    check_io_constraints(fixture, &mut diagnostics, &mut explanations);

    let feasible = !diagnostics.iter().any(is_fatal);
    let actions = if feasible {
        build_actions(fixture, &parsed)
    } else {
        Vec::new()
    };

    if !feasible {
        explanations.push(
            "Resolve all reported state and constraint diagnostics before applying changes.".into(),
        );
    } else if actions.is_empty() {
        explanations.push("Requested resource values already match the observed state.".into());
    }

    let rollback_considerations = vec![
        "Record the original value of each control file before applying actions, then restore changed files in reverse action order if rollback is needed.".into(),
        "A memory limit reduction can trigger reclaim and can fail if usage remains above the target. Recheck memory.current immediately before applying it.".into(),
        "Controller availability is hierarchical, and I/O weights apply only to devices visible to this cgroup.".into(),
    ];

    Plan {
        id: fixture.id.clone(),
        feasible,
        diagnostics,
        explanations,
        actions,
        rollback_considerations,
    }
}

fn check_controllers(fixture: &Fixture, diagnostics: &mut Vec<Diagnostic>) {
    for (controller, requested) in [
        (
            "memory",
            fixture.request.memory_max.is_some() || fixture.request.memory_high.is_some(),
        ),
        (
            "cpu",
            fixture.request.cpu_quota.is_some()
                || fixture.request.cpu_unlimited
                || fixture.request.cpu_period.is_some()
                || fixture.request.cpu_weight.is_some(),
        ),
        ("io", !fixture.request.io_weights.is_empty()),
    ] {
        if requested
            && !fixture
                .controllers
                .iter()
                .any(|available| available == controller)
        {
            add_diagnostic(
                diagnostics,
                "cgroup.controllers",
                "controller_unavailable",
                format!("{controller} controller is not available"),
            );
        }
    }
}

fn check_memory_constraints(
    fixture: &Fixture,
    parsed: &ParsedState,
    diagnostics: &mut Vec<Diagnostic>,
    explanations: &mut Vec<String>,
) {
    let request = &fixture.request;
    let requested_max = request.memory_max;
    let requested_high = request.memory_high;

    if let Some(target) = requested_max {
        if let Some(current) = parsed.memory_current {
            if target < current {
                add_diagnostic(
                    diagnostics,
                    "memory.max",
                    "infeasible",
                    format!(
                        "requested limit {target} bytes is below current usage {current} bytes"
                    ),
                );
            }
        }
        explanations.push(format!("memory.max target is {target} bytes"));
    }

    if let Some(target_high) = requested_high {
        explanations.push(format!("memory.high target is {target_high} bytes"));
    }

    let effective_max = requested_max.or(parsed.memory_max.flatten());
    let max_is_known = requested_max.is_some() || parsed.memory_max.is_some();
    if let Some(high) = requested_high {
        if max_is_known && effective_max.is_some_and(|max| high > max) {
            add_diagnostic(
                diagnostics,
                "memory.high",
                "infeasible",
                "requested memory.high exceeds the effective memory.max",
            );
        }
    } else if let Some(target_max) = requested_max {
        if let Some(Some(current_high)) = parsed.memory_high {
            if current_high > target_max {
                add_diagnostic(
                    diagnostics,
                    "memory.max",
                    "infeasible",
                    format!(
                        "requested memory.max {target_max} bytes is below the current memory.high {current_high} bytes"
                    ),
                );
            }
        }
    }
}

fn check_cpu_constraints(
    fixture: &Fixture,
    diagnostics: &mut Vec<Diagnostic>,
    explanations: &mut Vec<String>,
) {
    let request = &fixture.request;
    let period = request.cpu_period.unwrap_or(DEFAULT_CPU_PERIOD);
    if request.cpu_unlimited && request.cpu_quota.is_some() {
        add_diagnostic(
            diagnostics,
            "cpu.max",
            "infeasible",
            "unlimited CPU quota cannot be combined with a numeric quota",
        );
    }

    if let Some(quota) = request.cpu_quota {
        if quota == 0 {
            add_diagnostic(
                diagnostics,
                "cpu.max",
                "infeasible",
                "CPU quota must be positive",
            );
        }
        if quota > i64::MAX as u64 {
            add_diagnostic(
                diagnostics,
                "cpu.max",
                "infeasible",
                "CPU quota must fit in a signed 64-bit kernel value",
            );
        }
        if !(MIN_CPU_PERIOD..=MAX_CPU_PERIOD).contains(&period) {
            add_diagnostic(
                diagnostics,
                "cpu.max",
                "infeasible",
                format!("CPU period must be in {MIN_CPU_PERIOD}..={MAX_CPU_PERIOD} microseconds"),
            );
        }
        explanations.push(format!(
            "CPU quota allows {quota} microseconds of runtime per {period}-microsecond period"
        ));
    } else if request.cpu_unlimited {
        if !(MIN_CPU_PERIOD..=MAX_CPU_PERIOD).contains(&period) {
            add_diagnostic(
                diagnostics,
                "cpu.max",
                "infeasible",
                format!("CPU period must be in {MIN_CPU_PERIOD}..={MAX_CPU_PERIOD} microseconds"),
            );
        }
        explanations.push(format!(
            "CPU quota is unlimited with a {period}-microsecond period"
        ));
    } else if let Some(period) = request.cpu_period {
        add_diagnostic(
            diagnostics,
            "cpu.max",
            "infeasible",
            format!("CPU period {period} was requested without a quota"),
        );
    }

    if let Some(weight) = request.cpu_weight {
        if !(1..=10_000).contains(&weight) {
            add_diagnostic(
                diagnostics,
                "cpu.weight",
                "infeasible",
                "requested CPU weight must be in range 1..=10000",
            );
        } else {
            explanations.push(format!("CPU relative weight is {weight}"));
        }
    }
}

fn check_io_constraints(
    fixture: &Fixture,
    diagnostics: &mut Vec<Diagnostic>,
    explanations: &mut Vec<String>,
) {
    for (device, weight) in &fixture.request.io_weights {
        if !valid_device_id(device) {
            add_diagnostic(
                diagnostics,
                "io.weight",
                "infeasible",
                format!("device {device:?} must use a major:minor identifier"),
            );
        }
        if !(1..=10_000).contains(weight) {
            add_diagnostic(
                diagnostics,
                "io.weight",
                "infeasible",
                format!("I/O weight for {device} must be in range 1..=10000"),
            );
        }
        if valid_device_id(device) && (1..=10_000).contains(weight) {
            explanations.push(format!("I/O relative weight for {device} is {weight}"));
        }
    }
}

fn build_actions(fixture: &Fixture, parsed: &ParsedState) -> Vec<Action> {
    let mut ordered = Vec::new();
    let request = &fixture.request;

    if let Some(target_max) = request.memory_max {
        if parsed.memory_max != Some(Some(target_max)) {
            let raises_max = match parsed.memory_max {
                Some(Some(current_max)) => target_max > current_max,
                Some(None) => false,
                None => true,
            };
            let priority = if raises_max { 0 } else { 4 };
            ordered.push((
                priority,
                "memory.max".to_owned(),
                target_max.to_string(),
                "apply requested hard memory limit".to_owned(),
            ));
        }
    }

    if let Some(target_high) = request.memory_high {
        if parsed.memory_high != Some(Some(target_high)) {
            let lowers_high = match parsed.memory_high {
                Some(Some(current_high)) => target_high < current_high,
                Some(None) => false,
                None => true,
            };
            let priority = if lowers_high { 1 } else { 3 };
            ordered.push((
                priority,
                "memory.high".to_owned(),
                target_high.to_string(),
                "apply requested memory reclaim threshold".to_owned(),
            ));
        }
    }

    if request.cpu_unlimited || request.cpu_quota.is_some() {
        let period = request.cpu_period.unwrap_or(DEFAULT_CPU_PERIOD);
        let quota = request.cpu_quota;
        if parsed.cpu_max != Some((quota, Some(period))) {
            ordered.push((
                5,
                "cpu.max".to_owned(),
                format!(
                    "{} {period}",
                    quota.map_or_else(|| "max".to_owned(), |value| value.to_string())
                ),
                "apply quota and period together in one control-file write".to_owned(),
            ));
        }
    }

    if let Some(weight) = request.cpu_weight {
        if parsed.cpu_weight != Some(weight) {
            ordered.push((
                6,
                "cpu.weight".to_owned(),
                weight.to_string(),
                "set relative CPU share weight".to_owned(),
            ));
        }
    }

    for (device, weight) in &request.io_weights {
        let current = parsed
            .io_weight
            .as_ref()
            .and_then(|weights| weights.devices.get(device).or(weights.default.as_ref()));
        if current != Some(weight) {
            ordered.push((
                7,
                "io.weight".to_owned(),
                format!("{device} {weight}"),
                format!("set I/O weight for {device}"),
            ));
        }
    }

    ordered.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.cmp(&right.2))
    });

    ordered
        .into_iter()
        .enumerate()
        .map(|(index, (_, file, value, reason))| Action {
            sequence: index + 1,
            file,
            value,
            reason,
        })
        .collect()
}

fn valid_device_id(device: &str) -> bool {
    let Some((major, minor)) = device.split_once(':') else {
        return false;
    };
    !major.is_empty()
        && !minor.is_empty()
        && !minor.contains(':')
        && major.parse::<u32>().is_ok()
        && minor.parse::<u32>().is_ok()
}

fn is_fatal(diagnostic: &Diagnostic) -> bool {
    matches!(
        diagnostic.kind.as_str(),
        "infeasible"
            | "controller_unavailable"
            | "missing"
            | "malformed"
            | "too_large"
            | "too_many_lines"
            | "line_too_long"
    )
}

fn add_diagnostic(
    diagnostics: &mut Vec<Diagnostic>,
    field: &str,
    kind: &str,
    message: impl Into<String>,
) {
    diagnostics.push(Diagnostic {
        field: field.to_owned(),
        kind: kind.to_owned(),
        message: message.into(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Request;
    use std::collections::BTreeMap;

    #[test]
    fn invalid_target_suppresses_all_actions() {
        let fixture = Fixture {
            id: "invalid-memory".into(),
            state: BTreeMap::from([
                ("memory.max".into(), "max".into()),
                ("memory.high".into(), "max".into()),
                ("memory.current".into(), "2048".into()),
                ("cpu.max".into(), "max 100000".into()),
                ("cpu.weight".into(), "100".into()),
                ("io.weight".into(), "default 100".into()),
                ("cpu.stat".into(), "usage_usec 0".into()),
            ]),
            controllers: vec!["memory".into(), "cpu".into(), "io".into()],
            request: Request {
                memory_max: Some(1024),
                cpu_weight: Some(200),
                ..Request::default()
            },
        };

        let result = plan(&fixture);
        assert!(!result.feasible);
        assert!(result.actions.is_empty());
        assert!(result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == "infeasible"));
    }

    #[test]
    fn reductions_lower_memory_high_before_memory_max() {
        let fixture = Fixture {
            id: "memory-reduction".into(),
            state: BTreeMap::from([
                ("memory.max".into(), "4096".into()),
                ("memory.high".into(), "3072".into()),
                ("memory.current".into(), "512".into()),
                ("cpu.max".into(), "max 100000".into()),
                ("cpu.weight".into(), "100".into()),
                ("io.weight".into(), "default 100".into()),
                ("cpu.stat".into(), "usage_usec 0".into()),
            ]),
            controllers: vec!["memory".into()],
            request: Request {
                memory_max: Some(2048),
                memory_high: Some(1024),
                ..Request::default()
            },
        };

        let result = plan(&fixture);
        assert!(result.feasible, "{:?}", result.diagnostics);
        assert_eq!(result.actions[0].file, "memory.high");
        assert_eq!(result.actions[1].file, "memory.max");
    }

    #[test]
    fn increases_raise_memory_max_before_memory_high() {
        let fixture = Fixture {
            id: "memory-increase".into(),
            state: BTreeMap::from([
                ("memory.max".into(), "1024".into()),
                ("memory.high".into(), "512".into()),
                ("memory.current".into(), "256".into()),
            ]),
            controllers: vec!["memory".into()],
            request: Request {
                memory_max: Some(2048),
                memory_high: Some(1536),
                ..Request::default()
            },
        };

        let result = plan(&fixture);
        assert!(result.feasible, "{:?}", result.diagnostics);
        assert_eq!(result.actions[0].file, "memory.max");
        assert_eq!(result.actions[1].file, "memory.high");
    }

    #[test]
    fn unlimited_cpu_quota_is_written_as_kernel_max_token() {
        let fixture = Fixture {
            id: "unlimited-cpu".into(),
            state: BTreeMap::from([
                ("memory.max".into(), "max".into()),
                ("memory.high".into(), "max".into()),
                ("memory.current".into(), "0".into()),
                ("cpu.max".into(), "50000 100000".into()),
                ("cpu.weight".into(), "100".into()),
                ("io.weight".into(), "default 100".into()),
            ]),
            controllers: vec!["cpu".into()],
            request: Request {
                cpu_unlimited: true,
                ..Request::default()
            },
        };

        let result = plan(&fixture);
        assert!(result.feasible, "{:?}", result.diagnostics);
        assert_eq!(result.actions.len(), 1);
        assert_eq!(result.actions[0].file, "cpu.max");
        assert_eq!(result.actions[0].value, "max 100000");
    }

    #[test]
    fn device_request_matching_default_weight_is_already_satisfied() {
        let fixture = Fixture {
            id: "inherited-io-weight".into(),
            state: BTreeMap::from([("io.weight".into(), "default 400".into())]),
            controllers: vec!["io".into()],
            request: Request {
                io_weights: BTreeMap::from([("8:0".into(), 400)]),
                ..Request::default()
            },
        };

        let result = plan(&fixture);
        assert!(result.feasible, "{:?}", result.diagnostics);
        assert!(result.actions.is_empty());
    }
}
