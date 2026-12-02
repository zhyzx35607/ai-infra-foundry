use lock_contention_model::{generate, simulate, Config, LockKind, QueueDiscipline, Workload};
use std::env;

fn main() {
    if let Err(error) = run() {
        eprintln!("lock-model: {error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    let mut workload = Workload::default();
    let mut lock = LockKind::ReadWrite;
    let mut discipline = QueueDiscipline::Fifo;
    let mut bounded_wait = 8usize;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?;
        match arg.as_str() {
            "--ops" => workload.operations = parse(&value, &arg)?,
            "--seed" => workload.seed = parse(&value, &arg)?,
            "--arrival" => workload.arrival_interval = parse(&value, &arg)?,
            "--burst-every" => workload.burst_every = parse(&value, &arg)?,
            "--burst-size" => workload.burst_size = parse(&value, &arg)?,
            "--burst-interval" => workload.burst_interval = parse(&value, &arg)?,
            "--writers" => workload.writer_percent = parse(&value, &arg)?,
            "--hold-min" => workload.hold_min = parse(&value, &arg)?,
            "--hold-max" => workload.hold_max = parse(&value, &arg)?,
            "--lock" => {
                lock = match value.as_str() {
                    "mutex" => LockKind::Mutex,
                    "rwlock" => LockKind::ReadWrite,
                    _ => return Err("--lock must be mutex or rwlock".into()),
                }
            }
            "--fairness" => {
                discipline = match value.as_str() {
                    "fifo" => QueueDiscipline::Fifo,
                    "reader" => QueueDiscipline::ReaderPreferred,
                    "writer" => QueueDiscipline::WriterPreferred,
                    _ => return Err("--fairness must be fifo, reader, or writer".into()),
                }
            }
            "--bounded-wait" => bounded_wait = parse(&value, &arg)?,
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    let operations = generate(&workload)?;
    for (kind, policy) in [
        (lock, discipline),
        (LockKind::Mutex, QueueDiscipline::Fifo),
        (LockKind::ReadWrite, QueueDiscipline::WriterPreferred),
    ] {
        let report = simulate(
            &operations,
            &Config {
                lock: kind,
                discipline: policy,
                bounded_wait,
                max_time: u64::MAX,
            },
        )?;
        println!("{}", json(&report, workload.seed));
    }
    Ok(())
}
fn parse<T: std::str::FromStr>(s: &str, k: &str) -> Result<T, String> {
    s.parse().map_err(|_| format!("invalid value for {k}: {s}"))
}
fn name_lock(v: LockKind) -> &'static str {
    match v {
        LockKind::Mutex => "mutex",
        LockKind::ReadWrite => "rwlock",
    }
}
fn name_queue(v: QueueDiscipline) -> &'static str {
    match v {
        QueueDiscipline::Fifo => "fifo",
        QueueDiscipline::ReaderPreferred => "reader_preferred",
        QueueDiscipline::WriterPreferred => "writer_preferred",
    }
}
fn class_json(v: &lock_contention_model::ClassMetrics) -> String {
    format!("{{\"count\":{},\"throughput_per_time\":{},\"mean_wait\":{},\"p50_wait\":{},\"p95_wait\":{},\"p99_wait\":{},\"max_wait\":{},\"starved\":{}}}",v.count,v.throughput_per_time,v.mean_wait,v.p50_wait,v.p95_wait,v.p99_wait,v.max_wait,v.starved)
}
fn json(r: &lock_contention_model::Report, seed: u64) -> String {
    format!("{{\"type\":\"scenario\",\"seed\":{},\"lock\":\"{}\",\"discipline\":\"{}\",\"requested\":{},\"completed\":{},\"elapsed\":{},\"throughput_per_time\":{},\"utilization\":{},\"wait_mean\":{},\"wait_p50\":{},\"wait_p95\":{},\"wait_p99\":{},\"wait_max\":{},\"starved\":{},\"readers\":{},\"writers\":{}}}",seed,name_lock(r.lock),name_queue(r.discipline),r.requested,r.completed,r.elapsed,r.throughput_per_time,r.utilization,r.wait_mean,r.wait_p50,r.wait_p95,r.wait_p99,r.wait_max,r.starved,class_json(&r.readers),class_json(&r.writers))
}
