use oci_compose_planner::Manifest;
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read},
    process,
};

fn main() {
    let mut args = env::args().skip(1);
    let mut file = None;
    let mut vars = BTreeMap::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--var" => {
                let Some(pair) = args.next() else {
                    fail("--var requires NAME=VALUE", 2)
                };
                let Some((name, value)) = pair.split_once('=') else {
                    fail("--var requires NAME=VALUE", 2)
                };
                vars.insert(name.to_string(), value.to_string());
            }
            "-" => file = Some(arg),
            value if value.starts_with('-') => fail(&format!("unknown argument: {value}"), 2),
            value => {
                if file.replace(value.to_string()).is_some() {
                    fail("only one manifest may be supplied", 2);
                }
            }
        }
    }
    let Some(file) = file else {
        fail(
            "usage: oci-compose-planner MANIFEST.yaml [--var NAME=VALUE]",
            2,
        )
    };
    let input = if file == "-" {
        let mut input = String::new();
        if let Err(error) = io::stdin().read_to_string(&mut input) {
            fail(&error.to_string(), 2);
        }
        input
    } else {
        match fs::read_to_string(&file) {
            Ok(input) => input,
            Err(error) => fail(&format!("{file}: {error}"), 2),
        }
    };
    let plan = Manifest::parse(&input, &vars).plan();
    println!(
        "{}",
        serde_json::to_string_pretty(&plan).expect("plan JSON serialization")
    );
    if !plan.valid {
        process::exit(1);
    }
}

fn fail(message: &str, code: i32) -> ! {
    eprintln!("{message}");
    process::exit(code)
}
