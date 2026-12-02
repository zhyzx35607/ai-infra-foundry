use binary_protocol_capture::{decode, Config, Endian};
use std::{
    env,
    fs::File,
    io::{self, BufReader, Write},
    process,
};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        return Err("usage: binary-protocol-capture <input> <max-frame> [big|little] [length-offset] [length-width]".into());
    }
    let endian = if let Some(value) = args.get(2) {
        match value.as_str() {
            "big" => Endian::Big,
            "little" => Endian::Little,
            _ => return Err("endianness must be big or little".into()),
        }
    } else {
        Endian::Big
    };
    let length_offset = args.get(3).map_or(Ok(0), |value| value.parse())?;
    let length_width = args.get(4).map_or(Ok(4), |value| value.parse())?;
    let config = Config {
        max_frame: args[1].parse()?,
        endian,
        length_offset,
        length_width,
    };
    let input = File::open(&args[0])?;
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    decode(BufReader::new(input), &config, |record| {
        serde_json::to_writer(&mut out, &record).expect("serialize JSONL record");
        out.write_all(b"\n").expect("write JSONL record");
    })?;
    out.flush()?;
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(2);
    }
}
