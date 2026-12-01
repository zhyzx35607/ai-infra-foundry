use placement_solver::{solve, Input};
use std::{
    env, fs,
    io::{self, Read},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = match (args.next().as_deref(), args.next()) {
        (None, None) => None,
        (Some("--input" | "-i"), Some(path)) => Some(path),
        _ => return Err("usage: placement-solver [--input FILE]".into()),
    };
    let source = if let Some(path) = path {
        fs::read_to_string(path)?
    } else {
        let mut value = String::new();
        io::stdin().read_to_string(&mut value)?;
        value
    };
    let input: Input = serde_json::from_str(&source)?;
    println!("{}", serde_json::to_string_pretty(&solve(&input))?);
    Ok(())
}
