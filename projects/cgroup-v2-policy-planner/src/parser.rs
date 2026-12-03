use crate::{Diagnostic, Fixture, MAX_FILE_BYTES, MAX_LINES, MAX_LINE_BYTES};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct ParsedState {
    pub(crate) memory_max: Option<Option<u64>>,
    pub(crate) memory_high: Option<Option<u64>>,
    pub(crate) cpu_max: Option<(Option<u64>, Option<u64>)>,
    pub(crate) cpu_weight: Option<u64>,
    pub(crate) io_weight: Option<IoWeights>,
    pub(crate) memory_current: Option<u64>,
}

#[derive(Default)]
pub(crate) struct IoWeights {
    pub(crate) default: Option<u64>,
    pub(crate) devices: BTreeMap<String, u64>,
}

const MIN_CPU_PERIOD: u64 = 1_000;
const MAX_CPU_PERIOD: u64 = 1_000_000;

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

    let lines: Vec<_> = raw.lines().collect();
    if lines.len() > MAX_LINES {
        diagnostic(
            out,
            name,
            "too_many_lines",
            format!("file exceeds {MAX_LINES} lines"),
        );
        return None;
    }
    if lines.iter().any(|line| line.len() > MAX_LINE_BYTES) {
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
    let value = raw.trim();
    if value == "max" {
        return Ok(None);
    }
    value
        .parse::<u64>()
        .map(Some)
        .map_err(|_| format!("expected unsigned integer or max, found {value:?}"))
}

fn parse_device_id(value: &str) -> bool {
    value.split_once(':').is_some_and(|(major, minor)| {
        !major.is_empty()
            && !minor.is_empty()
            && major.parse::<u32>().is_ok()
            && minor.parse::<u32>().is_ok()
    })
}

fn parse_pair_file(
    name: &str,
    raw: &str,
    out: &mut Vec<Diagnostic>,
    required_key: Option<&str>,
) -> Option<BTreeMap<String, u64>> {
    let mut values = BTreeMap::new();
    let mut malformed = false;

    for line in raw.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 2 {
            diagnostic(
                out,
                name,
                "malformed",
                format!("expected key and unsigned integer pairs, found {line:?}"),
            );
            malformed = true;
            continue;
        }
        match fields[1].parse::<u64>() {
            Ok(value) => {
                if values.insert(fields[0].to_owned(), value).is_some() {
                    diagnostic(
                        out,
                        name,
                        "malformed",
                        format!("duplicate statistic field {:?}", fields[0]),
                    );
                    malformed = true;
                }
            }
            Err(_) => {
                diagnostic(
                    out,
                    name,
                    "malformed",
                    format!(
                        "statistic field {:?} must be an unsigned integer",
                        fields[0]
                    ),
                );
                malformed = true;
            }
        }
    }

    if let Some(key) = required_key {
        if !values.contains_key(key) {
            diagnostic(
                out,
                &format!("{name}.{key}"),
                "missing",
                format!("required statistic field {key} was not provided"),
            );
            malformed = true;
        }
    } else if values.is_empty() {
        diagnostic(
            out,
            name,
            "malformed",
            "expected at least one key and unsigned integer pair",
        );
        malformed = true;
    }

    (!malformed).then_some(values)
}

fn validate_io_stat(raw: &str, out: &mut Vec<Diagnostic>) {
    let mut devices = BTreeMap::<String, ()>::new();
    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.split_whitespace();
        let Some(device) = fields.next() else {
            continue;
        };
        if !parse_device_id(device) {
            diagnostic(
                out,
                "io.stat",
                "malformed",
                format!("invalid device identifier {device:?}, expected major:minor"),
            );
            continue;
        }
        if devices.insert(device.to_owned(), ()).is_some() {
            diagnostic(
                out,
                "io.stat",
                "malformed",
                format!("duplicate device entry {device}"),
            );
            continue;
        }

        let mut keys = BTreeMap::<String, ()>::new();
        let mut has_counter = false;
        for field in fields {
            let Some((key, value)) = field.split_once('=') else {
                diagnostic(
                    out,
                    "io.stat",
                    "malformed",
                    format!("expected key=value counter, found {field:?}"),
                );
                continue;
            };
            if key.is_empty() || value.parse::<u64>().is_err() {
                diagnostic(
                    out,
                    "io.stat",
                    "malformed",
                    format!("counter {field:?} must have a key and unsigned integer value"),
                );
                continue;
            }
            if keys.insert(key.to_owned(), ()).is_some() {
                diagnostic(
                    out,
                    "io.stat",
                    "malformed",
                    format!("duplicate counter {key:?} for device {device}"),
                );
            }
            has_counter = true;
        }
        if !has_counter {
            diagnostic(
                out,
                "io.stat",
                "malformed",
                format!("device {device} has no I/O counters"),
            );
        }
    }
}

fn parse_io_weight(raw: &str, out: &mut Vec<Diagnostic>) -> Option<IoWeights> {
    let mut weights = IoWeights::default();
    let mut seen_default = false;
    let mut malformed = false;

    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 2 {
            diagnostic(
                out,
                "io.weight",
                "malformed",
                format!("expected device major:minor and weight per line, found {line:?}"),
            );
            malformed = true;
            continue;
        }
        let value = match fields[1].parse::<u64>() {
            Ok(value @ 1..=10000) => value,
            _ => {
                diagnostic(
                    out,
                    "io.weight",
                    "malformed",
                    format!("weight {:?} must be in range 1..=10000", fields[1]),
                );
                malformed = true;
                continue;
            }
        };

        if fields[0] == "default" {
            if std::mem::replace(&mut seen_default, true) {
                diagnostic(
                    out,
                    "io.weight",
                    "malformed",
                    "duplicate default I/O weight",
                );
                malformed = true;
            } else {
                weights.default = Some(value);
            }
        } else if !parse_device_id(fields[0]) {
            diagnostic(
                out,
                "io.weight",
                "malformed",
                format!(
                    "invalid device identifier {:?}, expected major:minor",
                    fields[0]
                ),
            );
            malformed = true;
        } else if weights
            .devices
            .insert(fields[0].to_owned(), value)
            .is_some()
        {
            diagnostic(
                out,
                "io.weight",
                "malformed",
                format!("duplicate device entry {}", fields[0]),
            );
            malformed = true;
        }
    }

    if !seen_default {
        diagnostic(out, "io.weight", "malformed", "missing default I/O weight");
        malformed = true;
    }

    (!malformed).then_some(weights)
}

pub(crate) fn parse_state(fixture: &Fixture, out: &mut Vec<Diagnostic>) -> ParsedState {
    let mut parsed = ParsedState::default();

    for (key, value) in &fixture.state {
        let Some(raw) = bounded(key, value, out) else {
            continue;
        };
        match key.as_str() {
            "memory.max" | "memory.high" => match parse_limit(raw) {
                Ok(value) => {
                    if key == "memory.max" {
                        parsed.memory_max = Some(value);
                    } else {
                        parsed.memory_high = Some(value);
                    }
                }
                Err(message) => diagnostic(out, key, "malformed", message),
            },
            "memory.current" => match raw.trim().parse::<u64>() {
                Ok(value) => parsed.memory_current = Some(value),
                Err(_) => diagnostic(out, key, "malformed", "expected unsigned integer"),
            },
            "cpu.max" => {
                let fields: Vec<_> = raw.split_whitespace().collect();
                if fields.len() != 2 {
                    diagnostic(out, key, "malformed", "expected quota period or max period");
                    continue;
                }
                match (parse_limit(fields[0]), fields[1].parse::<u64>()) {
                    (Ok(quota), Ok(period))
                        if (MIN_CPU_PERIOD..=MAX_CPU_PERIOD).contains(&period)
                            && quota.is_none_or(|value| value > 0 && value <= i64::MAX as u64) =>
                    {
                        parsed.cpu_max = Some((quota, Some(period)));
                    }
                    _ => diagnostic(
                        out,
                        key,
                        "malformed",
                        "quota must be max or a positive signed 64-bit integer and period must be in 1000..=1000000",
                    ),
                }
            }
            "cpu.weight" => match raw.trim().parse::<u64>() {
                Ok(value @ 1..=10000) => parsed.cpu_weight = Some(value),
                _ => diagnostic(out, key, "malformed", "expected integer in range 1..=10000"),
            },
            "io.weight" => {
                parsed.io_weight = parse_io_weight(raw, out);
            }
            "memory.stat" => {
                let _ = parse_pair_file(key, raw, out, None);
            }
            "cpu.stat" => {
                let _ = parse_pair_file(key, raw, out, Some("usage_usec"));
            }
            "io.stat" => validate_io_stat(raw, out),
            _ => {}
        }
    }

    let request = &fixture.request;
    let mut required_files = Vec::new();
    if request.memory_max.is_some() || request.memory_high.is_some() {
        required_files.extend(["memory.max", "memory.high", "memory.current"]);
    }
    if request.cpu_quota.is_some() || request.cpu_period.is_some() || request.cpu_unlimited {
        required_files.push("cpu.max");
    }
    if request.cpu_weight.is_some() {
        required_files.push("cpu.weight");
    }
    if !request.io_weights.is_empty() {
        required_files.push("io.weight");
    }
    for name in required_files {
        if !fixture.state.contains_key(name) {
            diagnostic(out, name, "missing", "state file was not provided");
        }
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::parse_state;
    use crate::{Fixture, Request, MAX_FILE_BYTES};
    use std::collections::BTreeMap;

    #[test]
    fn optional_statistics_are_validated_when_present() {
        let mut fixture = Fixture {
            id: "statistics".into(),
            state: BTreeMap::from([
                ("cpu.stat".into(), "usage_usec 12\nuser_usec 8".into()),
                ("io.stat".into(), "8:0 rbytes=20 wbytes=30".into()),
                ("memory.stat".into(), "anon 4\nfile 3".into()),
            ]),
            request: Request::default(),
            controllers: Vec::new(),
        };
        let mut diagnostics = Vec::new();
        parse_state(&fixture, &mut diagnostics);
        assert!(diagnostics.is_empty());

        fixture
            .state
            .insert("memory.stat".into(), "anon not-a-number".into());
        fixture
            .state
            .insert("io.stat".into(), "8:0 rbytes=not-a-number".into());
        fixture
            .state
            .insert("cpu.stat".into(), "user_usec 8".into());
        let mut diagnostics = Vec::new();
        parse_state(&fixture, &mut diagnostics);
        assert!(diagnostics
            .iter()
            .any(|item| item.field == "memory.stat" && item.kind == "malformed"));
        assert!(diagnostics
            .iter()
            .any(|item| item.field == "io.stat" && item.kind == "malformed"));
        assert!(diagnostics
            .iter()
            .any(|item| item.field == "cpu.stat.usage_usec" && item.kind == "missing"));

        fixture
            .state
            .insert("memory.stat".into(), "x".repeat(MAX_FILE_BYTES + 1));
        let mut diagnostics = Vec::new();
        parse_state(&fixture, &mut diagnostics);
        assert!(diagnostics
            .iter()
            .any(|item| item.field == "memory.stat" && item.kind == "too_large"));
    }
}
