use multipart_upload_planner::{plan, UploadModel};
use std::{env, fs, process};

fn main() {
    let path = env::args().nth(1).unwrap_or_else(|| { eprintln!("usage: multipart-upload-planner <input.json>"); process::exit(2) });
    let input = fs::read_to_string(path).unwrap_or_else(|error| { eprintln!("{error}"); process::exit(2) });
    let model: UploadModel = serde_json::from_str(&input).unwrap_or_else(|error| { eprintln!("{error}"); process::exit(2) });
    let result = plan(&model).unwrap_or_else(|error| { eprintln!("{error}"); process::exit(2) });
    println!("{}", serde_json::to_string_pretty(&result).expect("serialize plan"));
}
