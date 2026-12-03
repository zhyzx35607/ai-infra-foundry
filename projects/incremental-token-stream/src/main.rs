use incremental_token_stream::{BpeStream, ByteBpe, Tokenizer};
use std::{
    env,
    fs::File,
    io::{self, BufWriter, Read, Write},
};
fn main() {
    if let Err(e) = run() {
        eprintln!("incremental-token-stream: {e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut chunk = 4096usize;
    let mut limit = 64 * 1024 * 1024u64;
    let mut path = None;
    let mut merges_path = None;
    let mut validate_utf8 = false;
    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--chunk-size" => chunk = args.next().ok_or("missing chunk size")?.parse()?,
            "--max-input" => limit = args.next().ok_or("missing input limit")?.parse()?,
            "--merges" => merges_path = Some(args.next().ok_or("missing merges file")?),
            "--validate-utf8" => validate_utf8 = true,
            "-" => path = Some(a),
            _ if a.starts_with('-') => return Err(format!("unknown option {a}").into()),
            _ => path = Some(a),
        }
    }
    if chunk == 0 {
        return Err("chunk size must be positive".into());
    }
    let bpe = if let Some(p) = merges_path {
        let text = std::fs::read_to_string(p)?;
        let mut merges = Vec::new();
        for (line_no, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let cols: Vec<u32> = line
                .split_whitespace()
                .map(str::parse)
                .collect::<Result<_, _>>()
                .map_err(|e| format!("merge line {}: {e}", line_no + 1))?;
            if cols.len() != 4 {
                return Err(
                    format!("merge line {} must have: left right rank id", line_no + 1).into(),
                );
            }
            merges.push((cols[0], cols[1], cols[2], cols[3]));
        }
        ByteBpe::try_new(&merges)?
    } else {
        ByteBpe::empty()
    };
    let mut input: Box<dyn Read> = match path {
        Some(p) if p != "-" => Box::new(File::open(p)?),
        _ => Box::new(io::stdin()),
    };
    let mut stream = BpeStream::new(bpe, limit);
    if validate_utf8 {
        stream = stream.with_utf8_validation()?;
    }
    let stdout = io::stdout();
    let mut output = BufWriter::new(stdout.lock());
    let mut buf = vec![0; chunk];
    let mut count = 0u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for t in stream.feed(&buf[..n])? {
            writeln!(
                output,
                "{{\"id\":{},\"start\":{},\"end\":{}}}",
                t.id, t.start, t.end
            )?;
            count += 1
        }
    }
    for t in stream.finalize()? {
        writeln!(
            output,
            "{{\"id\":{},\"start\":{},\"end\":{}}}",
            t.id, t.start, t.end
        )?;
        count += 1
    }
    output.flush()?;
    eprintln!(
        "{{\"tokens\":{count},\"input_bytes\":{},\"peak_buffered_bytes\":{}}}",
        stream.input_bytes(),
        stream.peak_buffered_bytes()
    );
    Ok(())
}
