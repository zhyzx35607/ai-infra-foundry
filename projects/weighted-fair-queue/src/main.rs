use std::collections::BTreeSet;
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

use weighted_fair_queue::simulator::{simulate, SimArrival, SimulationInput, TenantWeight};
use weighted_fair_queue::SchedulerConfig;

fn main() {
    if let Err(error) = run() {
        let _ = writeln!(io::stderr().lock(), "weighted-fair-queue: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let path = args.next().map(PathBuf::from);
    if args.next().is_some() {
        return Err("usage: weighted-fair-queue [JSONL-FILE|-]".into());
    }

    let mut input = SimulationInput {
        workers: 1,
        scheduler: SchedulerConfig::default(),
        tenants: Vec::new(),
        arrivals: Vec::new(),
    };
    let mut tenant_ids = BTreeSet::new();
    let mut request_ids = BTreeSet::new();
    let reader: Box<dyn BufRead> = match path.as_deref() {
        None => Box::new(BufReader::new(io::stdin().lock())),
        Some(path) if path == std::ffi::OsStr::new("-") => {
            Box::new(BufReader::new(io::stdin().lock()))
        }
        Some(path) => Box::new(BufReader::new(File::open(path)?)),
    };

    for (line_index, line) in reader.lines().enumerate() {
        let line_number = line_index + 1;
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let value: serde_json::Value = serde_json::from_str(trimmed)
            .map_err(|error| format!("line {line_number}: invalid JSON: {error}"))?;
        parse_event(
            value,
            line_number,
            &mut input,
            &mut tenant_ids,
            &mut request_ids,
        )?;
    }

    validate(&input)?;
    let report = simulate(input)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &report)?;
    writeln!(io::stdout().lock())?;
    Ok(())
}

fn parse_event(
    value: serde_json::Value,
    line: usize,
    input: &mut SimulationInput,
    tenant_ids: &mut BTreeSet<String>,
    request_ids: &mut BTreeSet<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("line {line}: each record must be a JSON object"))?;
    let kind = required_str(object, "type", line)?;

    match kind {
        "config" => {
            if let Some(workers) = optional_usize(object, "workers", line)? {
                input.workers = workers;
            }
            if let Some(quantum) = optional_u64(object, "quantum", line)? {
                input.scheduler.quantum = quantum;
            }
            if let Some(max_pending) =
                optional_usize_alias(object, "max_pending", "capacity", line)?
            {
                input.scheduler.max_pending = max_pending;
            }
            if let Some(max_pending_per_tenant) = optional_usize_alias(
                object,
                "max_pending_per_tenant",
                "per_tenant_capacity",
                line,
            )? {
                input.scheduler.max_pending_per_tenant = max_pending_per_tenant;
            }
            if let Some(drop_if_deadline_missed) =
                optional_bool(object, "drop_if_deadline_missed", line)?
            {
                input.scheduler.drop_if_deadline_missed = drop_if_deadline_missed;
            }
            if let Some(aging_interval) = optional_u64(object, "aging_interval", line)? {
                input.scheduler.aging_interval = aging_interval;
            }
        }
        "tenant" => {
            let tenant = optional_string_alias(object, "tenant", "id", line)?
                .ok_or_else(|| format!("line {line}: tenant record requires `tenant`"))?;
            let weight = required_u32(object, "weight", line)?;
            if !tenant_ids.insert(tenant.clone()) {
                return Err(format!("line {line}: duplicate tenant {tenant:?}").into());
            }
            input.tenants.push(TenantWeight { tenant, weight });
        }
        "arrival" | "request" | "job" => {
            let at = required_u64_alias(object, "at", "time", line)?;
            let id = required_str(object, "id", line)?.to_owned();
            let tenant = required_str(object, "tenant", line)?.to_owned();
            let cost = required_u64(object, "cost", line)?;
            let priority = optional_i32(object, "priority", line)?.unwrap_or(0);
            let deadline = optional_u64(object, "deadline", line)?;
            let cancel_at = optional_u64(object, "cancel_at", line)?;
            if !request_ids.insert(id.clone()) {
                return Err(format!("line {line}: duplicate request id {id:?}").into());
            }
            input.arrivals.push(SimArrival {
                at,
                id,
                tenant,
                cost,
                priority,
                deadline,
                cancel_at,
            });
        }
        other => return Err(format!("line {line}: unsupported record type {other:?}").into()),
    }

    Ok(())
}

fn validate(input: &SimulationInput) -> Result<(), Box<dyn std::error::Error>> {
    if input.workers == 0 {
        return Err("workers must be greater than zero".into());
    }
    if input.scheduler.max_pending == 0 || input.scheduler.max_pending_per_tenant == 0 {
        return Err("queue capacity limits must be greater than zero".into());
    }
    if input.tenants.iter().any(|tenant| tenant.weight == 0) {
        return Err("tenant weights must be greater than zero".into());
    }
    let tenants: BTreeSet<&str> = input
        .tenants
        .iter()
        .map(|tenant| tenant.tenant.as_str())
        .collect();
    if let Some(arrival) = input
        .arrivals
        .iter()
        .find(|arrival| !tenants.contains(arrival.tenant.as_str()))
    {
        return Err(format!(
            "request {:?} references undeclared tenant {:?}",
            arrival.id, arrival.tenant
        )
        .into());
    }
    Ok(())
}

fn required_str<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    field: &str,
    line: usize,
) -> Result<&'a str, Box<dyn std::error::Error>> {
    object
        .get(field)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("line {line}: `{field}` must be a string").into())
}

fn required_u64(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    line: usize,
) -> Result<u64, Box<dyn std::error::Error>> {
    optional_u64(object, field, line)?
        .ok_or_else(|| format!("line {line}: `{field}` is required").into())
}

fn required_u32(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    line: usize,
) -> Result<u32, Box<dyn std::error::Error>> {
    let value = required_u64(object, field, line)?;
    u32::try_from(value).map_err(|_| format!("line {line}: `{field}` exceeds u32").into())
}

fn required_u64_alias(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    alias: &str,
    line: usize,
) -> Result<u64, Box<dyn std::error::Error>> {
    optional_u64_alias(object, field, alias, line)?
        .ok_or_else(|| format!("line {line}: `{field}` is required").into())
}

fn optional_u64_alias(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    alias: &str,
    line: usize,
) -> Result<Option<u64>, Box<dyn std::error::Error>> {
    let primary = object.get(field);
    let alternate = object.get(alias);
    if primary.is_some() && alternate.is_some() {
        return Err(format!("line {line}: use either `{field}` or `{alias}`, not both").into());
    }
    match primary.or(alternate) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("line {line}: `{field}` must be a non-negative integer").into()),
    }
}

fn optional_u64(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    line: usize,
) -> Result<Option<u64>, Box<dyn std::error::Error>> {
    match object.get(field) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("line {line}: `{field}` must be a non-negative integer").into()),
    }
}

fn optional_usize_alias(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    alias: &str,
    line: usize,
) -> Result<Option<usize>, Box<dyn std::error::Error>> {
    optional_u64_alias(object, field, alias, line)?
        .map(|value| {
            usize::try_from(value).map_err(|_| format!("line {line}: `{field}` exceeds usize"))
        })
        .transpose()
        .map_err(Into::into)
}

fn optional_usize(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    line: usize,
) -> Result<Option<usize>, Box<dyn std::error::Error>> {
    optional_u64(object, field, line)?
        .map(|value| {
            usize::try_from(value).map_err(|_| format!("line {line}: `{field}` exceeds usize"))
        })
        .transpose()
        .map_err(Into::into)
}

fn optional_bool(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    line: usize,
) -> Result<Option<bool>, Box<dyn std::error::Error>> {
    match object.get(field) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| format!("line {line}: `{field}` must be a boolean").into()),
    }
}

fn optional_i32(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    line: usize,
) -> Result<Option<i32>, Box<dyn std::error::Error>> {
    match object.get(field) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .map(Some)
            .ok_or_else(|| format!("line {line}: `{field}` must be an i32 integer").into()),
    }
}

fn optional_string_alias(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    alias: &str,
    line: usize,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let primary = object.get(field);
    let alternate = object.get(alias);
    if primary.is_some() && alternate.is_some() {
        return Err(format!("line {line}: use either `{field}` or `{alias}`, not both").into());
    }
    match primary.or(alternate) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(str::to_owned)
            .map(Some)
            .ok_or_else(|| format!("line {line}: `{field}` must be a string").into()),
    }
}
