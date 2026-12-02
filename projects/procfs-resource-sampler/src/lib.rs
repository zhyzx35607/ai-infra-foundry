use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const MAX_PROC_FILE_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Validity {
    Valid,
    FirstSample,
    CounterReset,
    ProcessReused,
    Unavailable,
    Malformed,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Delta<T> {
    pub value: Option<T>,
    pub validity: Validity,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Memory {
    pub virtual_bytes: Option<u64>,
    pub resident_bytes: Option<u64>,
    pub peak_resident_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ProcessReport {
    pub pid: u32,
    pub command: Option<String>,
    pub cpu_ticks: Delta<u64>,
    pub read_bytes: Delta<u64>,
    pub write_bytes: Delta<u64>,
    pub memory: Memory,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct SnapshotReport {
    pub root: String,
    pub processes: Vec<ProcessReport>,
}

#[derive(Clone, Debug)]
struct Counters {
    start_time: Option<u64>,
    cpu: Option<u64>,
    read: Option<u64>,
    write: Option<u64>,
    command: String,
    memory: Memory,
    malformed_stat: bool,
}

#[derive(Default)]
pub struct Sampler {
    previous: BTreeMap<u32, Counters>,
}

impl Sampler {
    pub fn sample(&mut self, root: &Path, pids: &[u32]) -> SnapshotReport {
        let mut current = BTreeMap::new();
        for &pid in pids {
            if let Some(counters) = read_process(root, pid) {
                current.insert(pid, counters);
            }
        }
        let mut processes = Vec::with_capacity(current.len());
        for (&pid, now) in &current {
            let old = self.previous.get(&pid);
            let reused = old.is_some_and(|value| {
                matches!((value.start_time, now.start_time), (Some(before), Some(after)) if before != after)
            });
            let cpu_ticks = delta(
                old.map(|value| value.cpu),
                now.cpu,
                reused,
                now.malformed_stat,
                now.start_time.is_some(),
            );
            let read_bytes = delta(
                old.map(|value| value.read),
                now.read,
                reused,
                now.malformed_stat,
                now.start_time.is_some(),
            );
            let write_bytes = delta(
                old.map(|value| value.write),
                now.write,
                reused,
                now.malformed_stat,
                now.start_time.is_some(),
            );
            processes.push(ProcessReport {
                pid,
                command: Some(now.command.clone()),
                cpu_ticks,
                read_bytes,
                write_bytes,
                memory: now.memory.clone(),
            });
        }
        self.previous = current;
        SnapshotReport {
            root: root.display().to_string(),
            processes,
        }
    }
}

fn delta(
    old: Option<Option<u64>>,
    new: Option<u64>,
    reused: bool,
    malformed: bool,
    identity_available: bool,
) -> Delta<u64> {
    if reused {
        return Delta {
            value: None,
            validity: Validity::ProcessReused,
        };
    }
    if malformed {
        return Delta {
            value: None,
            validity: Validity::Malformed,
        };
    }
    if !identity_available {
        return Delta {
            value: None,
            validity: Validity::Unavailable,
        };
    }
    match (old, new) {
        (_, None) => Delta {
            value: None,
            validity: Validity::Unavailable,
        },
        (None, Some(_)) => Delta {
            value: None,
            validity: Validity::FirstSample,
        },
        (Some(None), Some(_)) => Delta {
            value: None,
            validity: Validity::Unavailable,
        },
        (Some(Some(before)), Some(after)) if after >= before => Delta {
            value: Some(after - before),
            validity: Validity::Valid,
        },
        (Some(Some(_)), Some(_)) => Delta {
            value: None,
            validity: Validity::CounterReset,
        },
    }
}

fn read_bounded(path: &Path) -> Option<String> {
    let mut bytes = Vec::with_capacity(MAX_PROC_FILE_BYTES as usize);
    File::open(path)
        .ok()?
        .take(MAX_PROC_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_PROC_FILE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn read_process(root: &Path, pid: u32) -> Option<Counters> {
    let dir = root.join(pid.to_string());
    let stat = read_bounded(&dir.join("stat"));
    let parsed = stat.as_deref().and_then(parse_stat);
    let (command, start_time, cpu, malformed_stat) = match parsed {
        Some(value) => (value.0, Some(value.1), Some(value.2), false),
        None => (String::new(), None, None, stat.is_some()),
    };
    let status = read_bounded(&dir.join("status"));
    let memory = status.as_deref().map(parse_status).unwrap_or(Memory {
        virtual_bytes: None,
        resident_bytes: None,
        peak_resident_bytes: None,
    });
    let io = read_bounded(&dir.join("io"));
    let (read, write) = io.as_deref().map(parse_io).unwrap_or((None, None));
    if stat.is_none() && status.is_none() && io.is_none() {
        return None;
    }
    Some(Counters {
        start_time,
        cpu,
        read,
        write,
        command: if command.is_empty() {
            format!("pid-{pid}")
        } else {
            command
        },
        memory,
        malformed_stat,
    })
}

fn parse_stat(input: &str) -> Option<(String, u64, u64)> {
    let open = input.find('(')?;
    let close = input.rfind(')')?;
    if close <= open {
        return None;
    }
    let command = input[open + 1..close].to_owned();
    let fields: Vec<&str> = input[close + 1..].split_whitespace().collect();
    if fields.len() <= 19 {
        return None;
    }
    let utime = fields[11].parse::<u64>().ok()?;
    let stime = fields[12].parse::<u64>().ok()?;
    let start = fields[19].parse::<u64>().ok()?;
    Some((command, start, utime.checked_add(stime)?))
}

fn parse_status(input: &str) -> Memory {
    let mut result = Memory {
        virtual_bytes: None,
        resident_bytes: None,
        peak_resident_bytes: None,
    };
    for line in input.lines() {
        let (key, rest) = match line.split_once(':') {
            Some(value) => value,
            None => continue,
        };
        let target = match key {
            "VmSize" => &mut result.virtual_bytes,
            "VmRSS" => &mut result.resident_bytes,
            "VmHWM" => &mut result.peak_resident_bytes,
            _ => continue,
        };
        *target = rest
            .split_whitespace()
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .and_then(|kb| kb.checked_mul(1024));
    }
    result
}

fn parse_io(input: &str) -> (Option<u64>, Option<u64>) {
    let mut read = None;
    let mut write = None;
    for line in input.lines() {
        if let Some(value) = line.strip_prefix("read_bytes:") {
            read = value.trim().parse().ok();
        }
        if let Some(value) = line.strip_prefix("write_bytes:") {
            write = value.trim().parse().ok();
        }
    }
    (read, write)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_command_may_contain_spaces_and_parentheses() {
        let mut fields = vec!["S".to_string(); 20];
        fields[11] = "10".into();
        fields[12] = "5".into();
        fields[19] = "99".into();
        let line = format!("123 (worker (pool) alpha) {}", fields.join(" "));
        assert_eq!(
            parse_stat(&line),
            Some(("worker (pool) alpha".into(), 99, 15))
        );
    }

    #[test]
    fn delta_classifies_missing_reset_and_reuse() {
        assert_eq!(
            delta(Some(Some(9)), Some(2), false, false, true).validity,
            Validity::CounterReset
        );
        assert_eq!(
            delta(Some(Some(9)), Some(12), true, false, true).validity,
            Validity::ProcessReused
        );
        assert_eq!(
            delta(Some(None), Some(12), false, false, true).validity,
            Validity::Unavailable
        );
    }
}
