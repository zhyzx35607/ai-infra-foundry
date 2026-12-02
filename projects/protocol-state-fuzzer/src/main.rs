use protocol_state_fuzzer::{generate, minimize, read_jsonl, replay, write_jsonl, Protocol};
use std::{
    env,
    fs::File,
    io::{BufReader, BufWriter},
};
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut a = env::args().skip(1);
    let Some(cmd) = a.next() else {
        return Err("usage: protocol-fuzz <generate|replay|minimize> ...".into());
    };
    match cmd.as_str() {
        "generate" => {
            let model: Protocol =
                serde_json::from_reader(File::open(a.next().ok_or("model path required")?)?)?;
            let seed = a.next().ok_or("seed required")?.parse()?;
            let len = a.next().ok_or("length required")?.parse()?;
            let mutations = a.next().unwrap_or_else(|| "0".into()).parse()?;
            let c = generate(&model, seed, len, mutations)?;
            for f in c.frames {
                println!("{}", serde_json::to_string(&f)?)
            }
        }
        "replay" | "minimize" => {
            let model: Protocol =
                serde_json::from_reader(File::open(a.next().ok_or("model path required")?)?)?;
            let path = a.next().ok_or("JSONL path required")?;
            let frames = read_jsonl(BufReader::new(File::open(path)?))?;
            if cmd == "minimize" {
                write_jsonl(
                    BufWriter::new(std::io::stdout()),
                    &minimize(&model, &frames),
                )?
            } else {
                let r = replay(&model, &frames);
                println!("{}", serde_json::to_string(&r)?);
                if !r.valid {
                    return Err("conversation rejected".into());
                }
            }
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
