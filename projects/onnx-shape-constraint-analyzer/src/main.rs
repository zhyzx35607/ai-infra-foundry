use onnx_shape_constraint_analyzer::analyze;
use std::{
    env, fs,
    io::{self, Read},
};
fn main() {
    let mut args = env::args().skip(1);
    let mut path = None;
    let mut limit = 64 * 1024 * 1024;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--max-bytes" => {
                limit = args
                    .next()
                    .and_then(|x| x.parse().ok())
                    .filter(|n| *n > 0)
                    .unwrap_or_else(|| {
                        eprintln!("--max-bytes requires a positive integer");
                        std::process::exit(2)
                    })
            }
            "-h" | "--help" => {
                println!("usage: onnx-shape-constraint-analyzer [--max-bytes N] MODEL.onnx (or - for stdin)");
                return;
            }
            _ if path.is_none() => path = Some(a),
            _ => {
                eprintln!("unexpected argument {a}");
                std::process::exit(2)
            }
        }
    }
    let Some(path) = path else {
        eprintln!("model path required");
        std::process::exit(2)
    };
    let result = if path == "-" {
        let mut b = Vec::new();
        io::stdin()
            .take(limit as u64 + 1)
            .read_to_end(&mut b)
            .map_err(|e| e.to_string())
            .and_then(|_| analyze(&b, limit))
    } else {
        fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|b| analyze(&b, limit))
    };
    match result {
        Ok(r) => println!("{}", serde_json::to_string_pretty(&r).unwrap()),
        Err(e) => {
            println!("{}", serde_json::json!({"error":e}));
            std::process::exit(1)
        }
    }
}
