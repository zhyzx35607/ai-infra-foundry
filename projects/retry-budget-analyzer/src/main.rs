use retry_budget_analyzer::{analyze, simulate, Config};
use std::{
    env, fs,
    io::{self, Read},
};

fn input(path: Option<&str>) -> Result<String, Box<dyn std::error::Error>> {
    let mut text = String::new();
    match path {
        Some(path) => text = fs::read_to_string(path)?,
        None => {
            io::stdin().read_to_string(&mut text)?;
        }
    }
    Ok(text)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut path = None;
    let mut simulation = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--simulate" => {
                let samples = args
                    .get(index + 1)
                    .ok_or("--simulate requires sample count")?
                    .parse()?;
                let seed = args
                    .get(index + 2)
                    .ok_or("--simulate requires seed")?
                    .parse()?;
                simulation = Some((samples, seed));
                index += 3;
            }
            "-h" | "--help" => {
                println!("Usage: retry-budget-analyzer [CONFIG.json] [--simulate SAMPLES SEED]\nRead config JSON from stdin when no path is given.");
                return Ok(());
            }
            value if value.starts_with('-') => return Err(format!("unknown option {value}").into()),
            value => {
                if path.replace(value).is_some() {
                    return Err("only one config path is supported".into());
                }
                index += 1;
            }
        }
    }
    let config: Config = serde_json::from_str(&input(path)?)?;
    let report = analyze(&config);
    let mut output = serde_json::to_value(report)?;
    if let Some((samples, seed)) = simulation {
        if let Some(root) = config.services.get(&config.root) {
            let result = simulate(&root.policy, samples, seed);
            let value = serde_json::to_value(result)?;
            let object = output.as_object_mut().ok_or("report is not an object")?;
            object.insert("simulation".into(), value);
        }
    }
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
