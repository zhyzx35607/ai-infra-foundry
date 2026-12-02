use std::{
    env, fs,
    io::{self, Read},
    process,
};

use regex_complexity_auditor::analyze;

fn main() {
    let mut arguments = env::args().skip(1);
    let input = match (arguments.next(), arguments.next()) {
        (Some(path), None) => fs::read_to_string(path).unwrap_or_else(|error| {
            eprintln!("cannot read input: {error}");
            process::exit(2);
        }),
        (None, None) => {
            let mut input = String::new();
            io::stdin()
                .read_to_string(&mut input)
                .unwrap_or_else(|error| {
                    eprintln!("cannot read stdin: {error}");
                    process::exit(2);
                });
            input
        }
        _ => {
            eprintln!("usage: regex-complexity-auditor [PATTERNS.txt] < patterns.txt");
            process::exit(2);
        }
    };
    for line in input.lines() {
        println!("{}", analyze(line).to_json());
    }
}
