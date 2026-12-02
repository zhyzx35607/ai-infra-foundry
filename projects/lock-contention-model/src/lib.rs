//! Reproducible discrete-event simulation for mutex and reader-writer workloads.
use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum OpClass {
    Reader,
    Writer,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockKind {
    Mutex,
    ReadWrite,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueDiscipline {
    Fifo,
    ReaderPreferred,
    WriterPreferred,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub id: usize,
    pub arrival: u64,
    pub class: OpClass,
    pub hold: u64,
}
#[derive(Clone, Debug)]
pub struct Workload {
    pub operations: usize,
    pub seed: u64,
    pub arrival_interval: u64,
    pub burst_every: usize,
    pub burst_size: usize,
    pub burst_interval: u64,
    pub writer_percent: u8,
    pub hold_min: u64,
    pub hold_max: u64,
}
impl Default for Workload {
    fn default() -> Self {
        Self {
            operations: 1000,
            seed: 1,
            arrival_interval: 1,
            burst_every: 0,
            burst_size: 0,
            burst_interval: 0,
            writer_percent: 20,
            hold_min: 1,
            hold_max: 10,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Config {
    pub lock: LockKind,
    pub discipline: QueueDiscipline,
    pub bounded_wait: usize,
    pub max_time: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            lock: LockKind::ReadWrite,
            discipline: QueueDiscipline::Fifo,
            bounded_wait: 8,
            max_time: 1_000_000_000,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub id: usize,
    pub class: OpClass,
    pub arrival: u64,
    pub start: u64,
    pub finish: u64,
    pub wait: u64,
}
#[derive(Clone, Debug)]
pub struct ClassMetrics {
    pub count: usize,
    pub throughput_per_time: f64,
    pub mean_wait: f64,
    pub p50_wait: u64,
    pub p95_wait: u64,
    pub p99_wait: u64,
    pub max_wait: u64,
    pub starved: usize,
}
#[derive(Clone, Debug)]
pub struct Report {
    pub lock: LockKind,
    pub discipline: QueueDiscipline,
    pub requested: usize,
    pub completed: usize,
    pub elapsed: u64,
    pub throughput_per_time: f64,
    pub utilization: f64,
    pub wait_mean: f64,
    pub wait_p50: u64,
    pub wait_p95: u64,
    pub wait_p99: u64,
    pub wait_max: u64,
    pub starved: usize,
    pub readers: ClassMetrics,
    pub writers: ClassMetrics,
    pub completions: Vec<Completion>,
}

#[derive(Clone, Copy)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}
pub fn generate(w: &Workload) -> Result<Vec<Operation>, String> {
    if w.writer_percent > 100 || w.hold_min == 0 || w.hold_max < w.hold_min {
        return Err("writer_percent must be <= 100 and holds must satisfy 1 <= min <= max".into());
    }
    let mut rng = Rng(w.seed.max(1));
    let mut now = 0u64;
    let mut output = Vec::with_capacity(w.operations);
    for id in 0..w.operations {
        if id > 0 {
            let burst_position = if w.burst_every == 0 {
                usize::MAX
            } else {
                id % w.burst_every
            };
            if w.burst_every > 0 && burst_position == 0 {
                now = now
                    .checked_add(w.burst_interval)
                    .ok_or("arrival timestamp overflow")?;
            }
            if !(w.burst_every > 0 && burst_position < w.burst_size) {
                now = now
                    .checked_add(w.arrival_interval)
                    .ok_or("arrival timestamp overflow")?;
            }
        }
        let class = if rng.next() % 100 < u64::from(w.writer_percent) {
            OpClass::Writer
        } else {
            OpClass::Reader
        };
        let span = w.hold_max - w.hold_min + 1;
        let hold = w.hold_min + rng.next() % span;
        output.push(Operation {
            id,
            arrival: now,
            class,
            hold,
        });
    }
    Ok(output)
}

pub fn simulate(ops: &[Operation], c: &Config) -> Result<Report, String> {
    if ops.iter().any(|o| o.hold == 0 || o.arrival > c.max_time) {
        return Err("operations require positive hold times and arrival <= max_time".into());
    }
    let mut ordered: Vec<usize> = (0..ops.len()).collect();
    ordered.sort_by_key(|&i| (ops[i].arrival, ops[i].id));
    let mut cursor = 0usize;
    let mut waiting: Vec<usize> = Vec::new();
    let mut events: BinaryHeap<Reverse<(u64, usize)>> = BinaryHeap::new();
    let mut active_readers = 0usize;
    let mut writer_active = false;
    let mut completions = Vec::with_capacity(ops.len());
    let mut busy = 0u64;
    while cursor < ordered.len() || !events.is_empty() {
        let arrival = ordered
            .get(cursor)
            .map(|&i| ops[i].arrival)
            .unwrap_or(u64::MAX);
        let finish = events.peek().map(|x| x.0 .0).unwrap_or(u64::MAX);
        let now = arrival.min(finish);
        while cursor < ordered.len() && ops[ordered[cursor]].arrival == now {
            waiting.push(ordered[cursor]);
            cursor += 1;
        }
        while let Some(Reverse((at, ix))) = events.peek().copied() {
            if at != now {
                break;
            }
            events.pop();
            if c.lock == LockKind::Mutex || ops[ix].class == OpClass::Writer {
                writer_active = false
            } else {
                active_readers -= 1
            }
        }
        let mut scheduler = Scheduler {
            ops,
            config: c,
            waiting: &mut waiting,
            active_readers: &mut active_readers,
            writer_active: &mut writer_active,
            events: &mut events,
            completions: &mut completions,
            busy: &mut busy,
        };
        scheduler.admit(now)?;
    }
    if completions.len() != ops.len() {
        return Err(format!(
            "simulation completed {} of {} operations",
            completions.len(),
            ops.len()
        ));
    }
    completions.sort_by_key(|x| (x.finish, x.id));
    let elapsed = completions.iter().map(|x| x.finish).max().unwrap_or(0);
    let mut waits: Vec<u64> = completions.iter().map(|x| x.wait).collect();
    waits.sort_unstable();
    let readers = class_metrics(&completions, OpClass::Reader, elapsed);
    let writers = class_metrics(&completions, OpClass::Writer, elapsed);
    let n = completions.len();
    Ok(Report {
        lock: c.lock,
        discipline: c.discipline,
        requested: ops.len(),
        completed: n,
        elapsed,
        throughput_per_time: ratio(n as u64, elapsed),
        utilization: if elapsed == 0 {
            0.0
        } else {
            busy as f64 / elapsed as f64
        },
        wait_mean: mean(&waits),
        wait_p50: percentile(&waits, 50),
        wait_p95: percentile(&waits, 95),
        wait_p99: percentile(&waits, 99),
        wait_max: waits.last().copied().unwrap_or(0),
        starved: completions.iter().filter(|x| x.wait > elapsed / 10).count(),
        readers,
        writers,
        completions,
    })
}
struct Scheduler<'a> {
    ops: &'a [Operation],
    config: &'a Config,
    waiting: &'a mut Vec<usize>,
    active_readers: &'a mut usize,
    writer_active: &'a mut bool,
    events: &'a mut BinaryHeap<Reverse<(u64, usize)>>,
    completions: &'a mut Vec<Completion>,
    busy: &'a mut u64,
}
impl Scheduler<'_> {
    fn admit(&mut self, now: u64) -> Result<(), String> {
        let ops = self.ops;
        let c = self.config;
        let q = &mut *self.waiting;
        let readers = &mut *self.active_readers;
        let writer = &mut *self.writer_active;
        let events = &mut *self.events;
        let done = &mut *self.completions;
        let busy = &mut *self.busy;
        loop {
            if *writer || q.is_empty() {
                return Ok(());
            }
            let writer_waiting = q.iter().any(|&i| ops[i].class == OpClass::Writer);
            let index = match c.lock {
                LockKind::Mutex => 0,
                LockKind::ReadWrite => match c.discipline {
                    QueueDiscipline::Fifo => {
                        if *readers == 0 {
                            0
                        } else {
                            return Ok(());
                        }
                    }
                    QueueDiscipline::WriterPreferred if writer_waiting && *readers == 0 => q
                        .iter()
                        .position(|&i| ops[i].class == OpClass::Writer)
                        .unwrap_or(0),
                    QueueDiscipline::WriterPreferred if writer_waiting => return Ok(()),
                    QueueDiscipline::ReaderPreferred if *readers > 0 => q
                        .iter()
                        .position(|&i| ops[i].class == OpClass::Reader)
                        .unwrap_or(q.len()),
                    _ => 0,
                },
            };
            if index >= q.len() {
                return Ok(());
            }
            let op_ix = q.remove(index);
            let op = &ops[op_ix];
            if c.lock == LockKind::Mutex || op.class == OpClass::Writer {
                if *readers > 0 {
                    q.insert(index, op_ix);
                    return Ok(());
                }
                *writer = true;
            } else {
                *readers += 1;
            }
            let finish = now
                .checked_add(op.hold)
                .ok_or("finish timestamp overflow")?;
            *busy = busy.saturating_add(op.hold);
            events.push(Reverse((finish, op_ix)));
            done.push(Completion {
                id: op.id,
                class: op.class,
                arrival: op.arrival,
                start: now,
                finish,
                wait: now.saturating_sub(op.arrival),
            });
            if c.lock == LockKind::Mutex || op.class == OpClass::Writer {
                return Ok(());
            }
            if c.discipline == QueueDiscipline::WriterPreferred
                && q.iter().any(|&i| ops[i].class == OpClass::Writer)
            {
                return Ok(());
            }
            // Under FIFO, readers behind the first writer cannot pass it.
            if c.discipline == QueueDiscipline::Fifo
                && q.iter().any(|&i| ops[i].class == OpClass::Writer)
            {
                return Ok(());
            }
            if c.bounded_wait > 0 && *readers >= c.bounded_wait && writer_waiting {
                return Ok(());
            }
        }
    }
}
fn ratio(n: u64, t: u64) -> f64 {
    if t == 0 {
        0.0
    } else {
        n as f64 / t as f64
    }
}
fn mean(v: &[u64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<u64>() as f64 / v.len() as f64
    }
}
fn percentile(v: &[u64], p: usize) -> u64 {
    if v.is_empty() {
        0
    } else {
        v[((v.len() - 1) * p) / 100]
    }
}
fn class_metrics(c: &[Completion], class: OpClass, elapsed: u64) -> ClassMetrics {
    let mut waits: Vec<_> = c
        .iter()
        .filter(|x| x.class == class)
        .map(|x| x.wait)
        .collect();
    waits.sort_unstable();
    let count = waits.len();
    let max_wait = waits.last().copied().unwrap_or(0);
    ClassMetrics {
        count,
        throughput_per_time: ratio(count as u64, elapsed),
        mean_wait: mean(&waits),
        p50_wait: percentile(&waits, 50),
        p95_wait: percentile(&waits, 95),
        p99_wait: percentile(&waits, 99),
        max_wait,
        starved: waits.iter().filter(|&&w| w > elapsed / 10).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn seeded_replay_and_duration_monotonicity() {
        let w = Workload {
            operations: 100,
            seed: 42,
            ..Workload::default()
        };
        let a = generate(&w).unwrap();
        assert_eq!(a, generate(&w).unwrap());
        let short = simulate(
            &a,
            &Config {
                max_time: u64::MAX,
                ..Config::default()
            },
        )
        .unwrap();
        let long_ops: Vec<_> = a
            .iter()
            .cloned()
            .map(|mut o| {
                o.hold *= 3;
                o
            })
            .collect();
        let long = simulate(
            &long_ops,
            &Config {
                max_time: u64::MAX,
                ..Config::default()
            },
        )
        .unwrap();
        assert_eq!(short.completed, 100);
        assert_eq!(long.completed, 100);
        assert!(long.elapsed >= short.elapsed);
        assert!(long.wait_mean >= short.wait_mean);
    }
    #[test]
    fn writer_preference_admits_writer_before_later_reader() {
        let ops = vec![
            Operation {
                id: 0,
                arrival: 0,
                class: OpClass::Reader,
                hold: 5,
            },
            Operation {
                id: 1,
                arrival: 1,
                class: OpClass::Writer,
                hold: 2,
            },
            Operation {
                id: 2,
                arrival: 2,
                class: OpClass::Reader,
                hold: 1,
            },
        ];
        let r = simulate(
            &ops,
            &Config {
                discipline: QueueDiscipline::WriterPreferred,
                max_time: 100,
                ..Config::default()
            },
        )
        .unwrap();
        let by_id: Vec<_> = (0..3)
            .map(|id| r.completions.iter().find(|x| x.id == id).unwrap())
            .collect();
        assert!(by_id[1].start <= by_id[2].start);
        assert_eq!(r.completed, 3);
    }
    #[test]
    fn fifo_prevents_reader_passing_waiting_writer() {
        let ops = vec![
            Operation {
                id: 0,
                arrival: 0,
                class: OpClass::Reader,
                hold: 5,
            },
            Operation {
                id: 1,
                arrival: 1,
                class: OpClass::Writer,
                hold: 2,
            },
            Operation {
                id: 2,
                arrival: 2,
                class: OpClass::Reader,
                hold: 1,
            },
        ];
        let r = simulate(
            &ops,
            &Config {
                discipline: QueueDiscipline::Fifo,
                max_time: 100,
                ..Config::default()
            },
        )
        .unwrap();
        let a = r.completions.iter().find(|x| x.id == 1).unwrap();
        let b = r.completions.iter().find(|x| x.id == 2).unwrap();
        assert!(a.start <= b.start);
    }
}
