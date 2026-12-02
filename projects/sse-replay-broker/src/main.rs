use sse_replay_broker::{encode_event, Broker, FileLog, SlowPolicy};
use std::{env, path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let journal = PathBuf::from(args.next().unwrap_or_else(|| "sse-replay.journal".into()));
    let mut broker = Broker::new(FileLog::open(journal)?, SlowPolicy::Disconnect);
    let mut current: Option<String> = None;
    for (line_no, line) in std::io::stdin().lines().enumerate() {
        let line = line?;
        let mut parts = line.splitn(3, ' ');
        let command = parts.next().unwrap_or("");
        match command {
            "publish" => {
                let body = parts.next().unwrap_or("");
                let data = parts.next().unwrap_or(body);
                let event = broker.publish(Some(body), data)?;
                println!(
                    "PUBLISHED queued={} lagged={:?}",
                    event.queued, event.lagged
                );
            }
            "connect" => {
                let key = parts.next().ok_or("connect requires subscriber key")?;
                let cursor: u64 = parts.next().ok_or("connect requires cursor")?.parse()?;
                let count = broker.subscribe(key, cursor, 2)?;
                current = Some(key.to_owned());
                println!("CONNECTED {key} replay={count}");
                while let Some(event) = broker.pop(key) {
                    print!("{}", encode_event(&event));
                }
            }
            "disconnect" => {
                if let Some(key) = current.take() {
                    println!("DISCONNECTED {key}");
                } else {
                    println!("DISCONNECTED none");
                }
            }
            "drain" => {
                let key = current
                    .as_deref()
                    .ok_or("drain requires an active connection")?;
                while let Some(event) = broker.pop(key) {
                    print!("{}", encode_event(&event));
                }
            }
            "retain" => {
                let first_id: u64 = parts
                    .next()
                    .ok_or("retain requires first sequence ID")?
                    .parse()?;
                broker.log.retain_from(first_id);
                println!("RETAINED from={first_id}");
            }
            "heartbeat" => print!(": heartbeat\n\n"),
            "" => {}
            _ => {
                return Err(
                    format!("trace line {}: unknown command {command:?}", line_no + 1).into(),
                )
            }
        }
    }
    Ok(())
}
