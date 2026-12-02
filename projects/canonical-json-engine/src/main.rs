use canonical_json_engine::{canonicalize, Limits};
use std::io::{self, Read};
fn main() {
    let mut limits = Limits::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if ![
            "--max-bytes",
            "--max-depth",
            "--max-collection",
            "--max-items",
        ]
        .contains(&flag)
        {
            eprintln!("unsupported option: {flag}");
            std::process::exit(2);
        }
        i += 1;
        let n = match args.get(i).and_then(|s| s.parse::<usize>().ok()) {
            Some(n) => n,
            None => {
                eprintln!("invalid value for {flag}");
                std::process::exit(2);
            }
        };
        match flag {
            "--max-bytes" => limits.max_bytes = n,
            "--max-depth" => limits.max_depth = n,
            "--max-collection" => limits.max_collection_len = n,
            _ => limits.max_items = n,
        }
        i += 1;
    }
    let mut input = Vec::new();
    if io::stdin().read_to_end(&mut input).is_err() {
        eprintln!("failed to read stdin");
        std::process::exit(1);
    }
    match canonicalize(&input, limits) {
        Ok(result) => {
            let canonical = String::from_utf8(result.bytes).expect("canonical JSON is UTF-8");
            println!(
                "{{\"canonical\":{},\"sha256\":\"{}\"}}",
                serde_json::to_string(&canonical).unwrap(),
                result.sha256
            );
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
