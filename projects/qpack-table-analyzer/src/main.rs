use qpack_table_analyzer::{analyze, Input};
use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};
fn run() -> Result<(), String> {
    let arg = env::args().nth(1);
    if env::args().len() > 2 {
        return Err("usage: qpack-table-analyzer [FILE]".into());
    }
    let mut text = String::new();
    if let Some(path) = arg {
        text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    } else {
        io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
    }
    let input: Input = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let report = analyze(&input);
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("qpack-table-analyzer: {e}");
            ExitCode::FAILURE
        }
    }
}
