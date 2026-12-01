use clap::Parser;
use parquet_profiler::{profile, CompareOp, Limits, Predicate, Scalar};
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Bounded, read-only Parquet metadata profiler")]
struct Args {
    path: PathBuf,
    #[arg(long, default_value_t = 1000)]
    max_files: usize,
    #[arg(long, default_value_t = 10000)]
    max_row_groups: usize,
    #[arg(long, default_value_t = 1000)]
    max_columns: usize,
    #[arg(long)]
    predicate_column: Option<String>,
    #[arg(long, value_enum)]
    op: Option<Operation>,
    #[arg(long)]
    value: Option<String>,
    #[arg(long, value_enum, default_value_t = ValueType::Integer)]
    value_type: ValueType,
}
#[derive(Clone, clap::ValueEnum)]
enum Operation {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}
#[derive(Clone, clap::ValueEnum)]
enum ValueType {
    Integer,
    Float,
    Text,
    Boolean,
}
fn main() {
    let args = Args::parse();
    let predicate = match (args.predicate_column, args.op, args.value) {
        (None, None, None) => None,
        (Some(column), Some(op), Some(value)) => {
            let scalar = match args.value_type {
                ValueType::Integer => value.parse().ok().map(Scalar::Integer),
                ValueType::Float => value.parse().ok().map(Scalar::Float),
                ValueType::Text => Some(Scalar::Text(value)),
                ValueType::Boolean => value.parse().ok().map(Scalar::Boolean),
            }
            .unwrap_or_else(|| fail("predicate value does not match --value-type"));
            Some(Predicate {
                column,
                op: match op {
                    Operation::Lt => CompareOp::Lt,
                    Operation::Le => CompareOp::Le,
                    Operation::Eq => CompareOp::Eq,
                    Operation::Ge => CompareOp::Ge,
                    Operation::Gt => CompareOp::Gt,
                },
                value: scalar,
            })
        }
        _ => fail("predicate requires --predicate-column, --op, and --value"),
    };
    match profile(
        &args.path,
        &Limits {
            max_files: args.max_files,
            max_row_groups: args.max_row_groups,
            max_columns: args.max_columns,
        },
        predicate.as_ref(),
    ) {
        Ok(report) => println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("report serialization")
        ),
        Err(error) => fail(&error.to_string()),
    }
}
fn fail(message: &str) -> ! {
    eprintln!("parquet-profiler: {message}");
    std::process::exit(2)
}
