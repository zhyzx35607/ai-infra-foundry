use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader, Write},
};
use streaming_json_projector::{project, Limits, Selector};

fn main() {
    if let Err(error) = run() {
        eprintln!(
            "{{\"error\":{}}}",
            serde_json::to_string(&error.to_string()).unwrap_or_else(|_| "\"error\"".into())
        );
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "json".into());
    if mode != "json" && mode != "jsonl" {
        return Err("mode must be json or jsonl".into());
    }
    let file=args.next().ok_or("usage: json-project <json|jsonl> <file> <path>... [--max-input N --max-token N --max-depth N]")?;
    let mut selectors = Vec::new();
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-input" => {
                limits.max_input_bytes = args.next().ok_or("missing limit")?.parse()?
            }
            "--max-token" => {
                limits.max_token_bytes = args.next().ok_or("missing limit")?.parse()?
            }
            "--max-depth" => limits.max_depth = args.next().ok_or("missing limit")?.parse()?,
            _ => selectors.push(Selector::compile(&arg).map_err(io::Error::other)?),
        }
    }
    if selectors.is_empty() {
        return Err("at least one selector path is required".into());
    }
    let input = File::open(file)?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    if mode == "jsonl" {
        let mut total = 0usize;
        for line in BufReader::new(input).split(b'\n') {
            let line = line?;
            total = total.saturating_add(line.len());
            if total > limits.max_input_bytes {
                return Err("JSONL input limit exceeded".into());
            }
            if line.is_empty() {
                continue;
            }
            let mut result = project(line.as_slice(), &selectors, limits.clone())?;
            result.peak_buffer_bytes = result.peak_buffer_bytes.max(line.len());
            write_result(&mut output, &result)?;
            total = total.saturating_add(1);
        }
    } else {
        let result = project(BufReader::new(input), &selectors, limits)?;
        write_result(&mut output, &result)?;
    }
    Ok(())
}
fn write_result(
    output: &mut impl Write,
    result: &streaming_json_projector::Projection,
) -> io::Result<()> {
    let mut values = serde_json::Map::new();
    for (path, value) in &result.values {
        values.insert(path.clone(), value.clone());
    }
    let json = serde_json::json!({"values":values,"diagnostics":result.diagnostics,"bytes_read":result.bytes_read,"peak_buffer_bytes":result.peak_buffer_bytes});
    serde_json::to_writer(&mut *output, &json)?;
    writeln!(output)
}
