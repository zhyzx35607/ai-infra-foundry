use multipart_upload_planner::{plan_upload, ProviderProfile};
use serde::Deserialize;
use std::io::{self, Read};

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum Input {
    Plan {
        profile: ProviderProfile,
        object_size_bytes: u64,
        concurrency: usize,
    },
    Trace {
        profile: ProviderProfile,
        object_size_bytes: u64,
        concurrency: usize,
        events: Vec<multipart_upload_planner::trace::Event>,
    },
}

fn run() -> Result<serde_json::Value, String> {
    let mut raw = String::new();
    io::stdin()
        .take(1_048_577)
        .read_to_string(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() > 1_048_576 {
        return Err("input exceeds 1 MiB".into());
    }
    let input: Input = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    match input {
        Input::Plan {
            profile,
            object_size_bytes,
            concurrency,
        } => {
            let plan = plan_upload(&profile, object_size_bytes, concurrency)?;
            serde_json::to_value(plan).map_err(|e| e.to_string())
        }
        Input::Trace {
            profile,
            object_size_bytes,
            concurrency,
            events,
        } => {
            let plan = plan_upload(&profile, object_size_bytes, concurrency)?;
            let report = multipart_upload_planner::trace::reduce_trace(plan, events);
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
    }
}

fn main() {
    match run() {
        Ok(value) => println!("{}", value),
        Err(error) => {
            eprintln!("multipart-upload-planner: {error}");
            std::process::exit(2);
        }
    }
}
