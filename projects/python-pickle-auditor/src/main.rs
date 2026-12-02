use python_pickle_auditor::{audit, Limits};
use std::{
    env, fs,
    io::{self, Read},
    process,
};
fn main() {
    let mut limits = Limits::default();
    let mut input: Option<String> = None;
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--max-bytes" | "--max-stack" | "--max-memo" | "--max-ops" => {
                if i + 1 >= args.len() {
                    eprintln!("missing value for {}", args[i]);
                    process::exit(2)
                }
                let n = args[i + 1].parse::<usize>().unwrap_or_else(|_| {
                    eprintln!("invalid limit");
                    process::exit(2)
                });
                match args[i].as_str() {
                    "--max-bytes" => limits.max_bytes = n,
                    "--max-stack" => limits.max_stack = n,
                    "--max-memo" => limits.max_memo = n,
                    _ => limits.max_ops = n,
                }
                i += 2
            }
            "-h" | "--help" => {
                println!("pickle-auditor [--max-bytes N] [--max-stack N] [--max-memo N] [--max-ops N] [FILE|-]");
                return;
            }
            x if x.starts_with('-') && x != "-" => {
                eprintln!("unknown option: {x}");
                process::exit(2)
            }
            x => {
                if input.replace(x.to_string()).is_some() {
                    eprintln!("only one input file is supported");
                    process::exit(2)
                }
                i += 1
            }
        }
    }
    let bytes = match input.as_deref() {
        None | Some("-") => {
            let mut b = vec![];
            io::stdin().read_to_end(&mut b).unwrap_or_else(|e| {
                eprintln!("stdin: {e}");
                process::exit(2)
            });
            b
        }
        Some(path) => fs::read(path).unwrap_or_else(|e| {
            eprintln!("{path}: {e}");
            process::exit(2)
        }),
    };
    let report = audit(&bytes, &limits);
    println!("{}", serde_json::to_string(&report).unwrap());
}
