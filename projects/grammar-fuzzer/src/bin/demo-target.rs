use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    if io::stdin().read_to_string(&mut input).is_err() {
        std::process::exit(2);
    }
    let branch = if input.contains("BAD") { "bad" } else if input.contains("OK") { "ok" } else { "other" };
    println!("branch={branch};bytes={}", input.len());
    if branch == "bad" { std::process::exit(1); }
}
