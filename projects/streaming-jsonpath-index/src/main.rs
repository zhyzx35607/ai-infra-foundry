use serde_json::Value;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use streaming_jsonpath_index::storage::{read_index, write_index, Scalar};
use streaming_jsonpath_index::{equality, existence, index_jsonl, write_jsonl, IndexLimits};

fn usage() -> &'static str {
    "usage: jsonpath-index index INPUT INDEX --path JSONPATH [--path JSONPATH] [--max-line-bytes N] [--max-token-bytes N] [--max-depth N] [--max-paths N] [--max-postings N]\n       jsonpath-index query INDEX --path JSONPATH [--equals JSON_SCALAR | --exists]"
}

fn option_value(args: &[String], cursor: &mut usize) -> Result<String, String> {
    *cursor += 1;
    args.get(*cursor)
        .cloned()
        .ok_or_else(|| "option is missing its value".to_owned())
}

fn parse_limit<T: std::str::FromStr>(args: &[String], cursor: &mut usize) -> Result<T, String> {
    option_value(args, cursor)?
        .parse()
        .map_err(|_| "invalid numeric limit".to_owned())
}

fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    match args.get(1).map(String::as_str) {
        Some("index") => {
            if args.len() < 5 {
                return Err(usage().into());
            }
            let input = &args[2];
            let output = &args[3];
            let mut paths = Vec::new();
            let mut limits = IndexLimits::default();
            let mut cursor = 4;
            while cursor < args.len() {
                match args[cursor].as_str() {
                    "--path" => paths.push(option_value(args, &mut cursor)?),
                    "--max-line-bytes" => limits.max_line_bytes = parse_limit(args, &mut cursor)?,
                    "--max-token-bytes" => limits.max_token_bytes = parse_limit(args, &mut cursor)?,
                    "--max-depth" => limits.max_depth = parse_limit(args, &mut cursor)?,
                    "--max-paths" => limits.max_paths = parse_limit(args, &mut cursor)?,
                    "--max-postings" => limits.max_postings = parse_limit(args, &mut cursor)?,
                    unknown => return Err(format!("unknown option {unknown}\n{}", usage()).into()),
                }
                cursor += 1;
            }
            let postings = index_jsonl(BufReader::new(File::open(input)?), &paths, &limits)?;
            write_index(output, &postings)?;
        }
        Some("query") => {
            if args.len() < 5 {
                return Err(usage().into());
            }
            let index = &args[2];
            let mut path = None;
            let mut equals = None;
            let mut exists = false;
            let mut cursor = 3;
            while cursor < args.len() {
                match args[cursor].as_str() {
                    "--path" => path = Some(option_value(args, &mut cursor)?),
                    "--equals" => equals = Some(option_value(args, &mut cursor)?),
                    "--exists" => exists = true,
                    unknown => return Err(format!("unknown option {unknown}\n{}", usage()).into()),
                }
                cursor += 1;
            }
            let path = path.ok_or("query requires --path")?;
            if equals.is_some() && exists {
                return Err("--equals and --exists are mutually exclusive".into());
            }
            if equals.is_none() && !exists {
                return Err("query requires either --equals or --exists".into());
            }
            let postings = read_index(index)?;
            let mut writer = BufWriter::new(std::io::stdout().lock());
            if let Some(json) = equals {
                let value: Value = serde_json::from_str(&json)?;
                let value = Scalar::from_json(&value).ok_or("query value must be a JSON scalar")?;
                write_jsonl(&mut writer, &equality(&postings, &path, &value))?;
            } else {
                write_jsonl(&mut writer, &existence(&postings, &path))?;
            }
        }
        _ => return Err(usage().into()),
    }
    Ok(())
}

fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    if let Err(error) = run(&args) {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
