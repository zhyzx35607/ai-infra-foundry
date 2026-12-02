use std::io::{self, Read};
fn main() {
    let mut input = String::new();
    if io::stdin().read_to_string(&mut input).is_err() {
        std::process::exit(2)
    }
    let max = std::env::var("MAX_NODES")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(256);
    println!("{}", vector_clock_analyzer::analyze(&input, max));
}
