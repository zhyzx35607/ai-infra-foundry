use clap::Parser;
use python_wheel_auditor::{audit_path, Limits};

#[derive(Parser)]
#[command(about = "Bounded offline Python wheel safety auditor")]
struct Args {
    wheel: String,
    #[arg(long, default_value_t = 10_000)]
    max_entries: usize,
    #[arg(long, default_value_t = 536_870_912)]
    max_compressed: u64,
    #[arg(long, default_value_t = 1_073_741_824)]
    max_uncompressed: u64,
    #[arg(long, default_value_t = 268_435_456)]
    max_member: u64,
}
fn main() {
    let args = Args::parse();
    let limits = Limits {
        entries: args.max_entries,
        compressed_bytes: args.max_compressed,
        uncompressed_bytes: args.max_uncompressed,
        member_bytes: args.max_member,
    };
    match audit_path(&args.wheel, &limits) {
        Ok(report) => {
            let valid = report.valid;
            println!(
                "{}",
                serde_json::to_string(&report).expect("report serializes")
            );
            if !valid {
                std::process::exit(1);
            }
        }
        Err(error) => {
            println!("{{\"wheel\":{},\"valid\":false,\"findings\":[{{\"severity\":\"error\",\"code\":\"archive_error\",\"path\":null,\"message\":{}}}]}}", serde_json::to_string(&args.wheel).unwrap(), serde_json::to_string(&error).unwrap());
            std::process::exit(2);
        }
    }
}
