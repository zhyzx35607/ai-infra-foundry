use std::{env, fs, process};
use vector_quantization_planner::{sweep, Constraints, Dataset, Quantizer};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    let (data, constraints) = if args.len() == 2 && args[1] == "demo" {
        (
            Dataset::parse_json(include_str!("../examples/synthetic.json"))?,
            Constraints {
                max_index_bytes: None,
                min_recall: None,
            },
        )
    } else if args.len() == 2 {
        (
            Dataset::parse_json(&fs::read_to_string(&args[1])?)?,
            Constraints {
                max_index_bytes: None,
                min_recall: None,
            },
        )
    } else if args.len() == 4 && args[1] == "sweep" {
        let data = Dataset::parse_json(&fs::read_to_string(&args[2])?)?;
        let constraints: Constraints = serde_json::from_str(&fs::read_to_string(&args[3])?)?;
        (data, constraints)
    } else {
        eprintln!("usage: vector-quantization-planner <dataset.json> | demo | sweep <dataset.json> <constraints.json>");
        process::exit(2);
    };
    let mut candidates = Vec::new();
    for bits in [1, 2, 4, 8, 16] {
        candidates.push(Quantizer::Scalar { bits });
    }
    for subquantizers in [1, data.dimension] {
        for bits in [1, 2, 4, 8, 16] {
            candidates.push(Quantizer::Product {
                subquantizers,
                bits,
            });
        }
    }
    let result = sweep(&data, &candidates, &constraints)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(1);
    }
}
