use multipart_upload_planner::{plan, simulate_recovery, Checkpoint, UploadModel};
use std::{env, fs, process};

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("{message}");
    process::exit(2);
}

fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> T {
    let input = fs::read_to_string(path).unwrap_or_else(|error| fail(error));
    serde_json::from_str(&input).unwrap_or_else(|error| fail(error))
}

fn print_json<T: serde::Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).expect("serialize output")
    );
}

fn usage() -> ! {
    fail("usage: multipart-upload-planner plan <model.json> | inspect <checkpoint.json> | recover <model.json> <checkpoint.json> <failed-part> <retries>")
}

fn main() {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("plan") => {
            let path = args.next().unwrap_or_else(|| usage());
            if args.next().is_some() {
                usage();
            }
            let model: UploadModel = read_json(&path);
            print_json(&plan(&model).unwrap_or_else(|error| fail(error)));
        }
        Some("inspect") => {
            let path = args.next().unwrap_or_else(|| usage());
            if args.next().is_some() {
                usage();
            }
            let checkpoint: Checkpoint = read_json(&path);
            print_json(&checkpoint);
        }
        Some("recover") => {
            let model_path = args.next().unwrap_or_else(|| usage());
            let checkpoint_path = args.next().unwrap_or_else(|| usage());
            let failed_part = args
                .next()
                .unwrap_or_else(|| usage())
                .parse()
                .unwrap_or_else(|error| fail(error));
            let retries = args
                .next()
                .unwrap_or_else(|| usage())
                .parse()
                .unwrap_or_else(|error| fail(error));
            if args.next().is_some() {
                usage();
            }
            let model: UploadModel = read_json(&model_path);
            let checkpoint: Checkpoint = read_json(&checkpoint_path);
            let plan = plan(&model).unwrap_or_else(|error| fail(error));
            print_json(
                &simulate_recovery(&checkpoint, &plan, failed_part, retries)
                    .unwrap_or_else(|error| fail(error)),
            );
        }
        _ => usage(),
    }
}
