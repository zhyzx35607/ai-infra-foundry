use oci_seccomp_compiler::{compile_analyzed, inspect, inspect_profile, parse};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

fn main() {
    let args: Vec<String> = env::args().collect();
    let Some(cmd) = args.get(1).map(String::as_str) else {
        usage();
        process::exit(2);
    };
    if cmd != "compile" && cmd != "check" && cmd != "inspect" {
        usage();
        process::exit(2);
    }
    let Some(path) = args.get(2) else {
        usage();
        process::exit(2);
    };
    let input = if path == "-" {
        let mut s = String::new();
        if let Err(e) = io::stdin().read_to_string(&mut s) {
            eprintln!("read: {e}");
            process::exit(1);
        }
        s
    } else {
        match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("read {path}: {e}");
                process::exit(1);
            }
        }
    };
    if cmd == "inspect" {
        match inspect_profile(&input) {
            Ok(summary) => println!("{}", serde_json::to_string_pretty(&summary).unwrap()),
            Err(es) => {
                for e in es {
                    eprintln!("{e}");
                }
                process::exit(1);
            }
        }
        return;
    }
    let policy = match parse(&input) {
        Ok(p) => p,
        Err(es) => {
            for e in es {
                eprintln!("{e}");
            }
            process::exit(1);
        }
    };
    match compile_analyzed(&policy) {
        Ok((profile, warnings)) => {
            for warning in warnings {
                eprintln!("warning: {warning}");
            }
            if cmd == "compile" {
                println!("{}", inspect(&profile));
            }
        }
        Err(es) => {
            for e in es {
                eprintln!("{e}");
            }
            process::exit(1);
        }
    }
}
fn usage() {
    eprintln!("usage: oci-seccomp-compiler <compile|check|inspect> <policy-or-profile.json|->");
}
