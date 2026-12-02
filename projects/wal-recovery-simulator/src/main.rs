use std::{env, fs, process::ExitCode};
use wal_recovery_simulator::{crash_schedule, recover, simulate, WalRecord};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else { eprintln!("usage: wal-recovery-simulator <records.json> [--schedule] [--require-fsync]"); return ExitCode::from(2); };
    let schedule = args.any(|arg| arg == "--schedule");
    let require_fsync = env::args().any(|arg| arg == "--require-fsync");
    let result = fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|input| serde_json::from_str::<Vec<WalRecord>>(&input).map_err(|e| e.to_string()));
    match result {
        Ok(records) => {
            if schedule {
                let runs: Vec<_> = crash_schedule(records.len(), true, true).into_iter().map(|point| {
                    let recovery = simulate(&records, &point, require_fsync);
                    serde_json::json!({"crash":point,"recovery":recovery})
                }).collect();
                println!("{}", serde_json::to_string_pretty(&runs).expect("serialize"));
            } else {
                let recovery = recover(&records);
                println!("{}", serde_json::to_string_pretty(&recovery).expect("serialize"));
            }
            ExitCode::SUCCESS
        }
        Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
    }
}
