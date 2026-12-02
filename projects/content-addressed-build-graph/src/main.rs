use std::{
    env, fs,
    io::{self, Read},
    process,
};
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() > 1 {
        eprintln!("usage: content-addressed-build-graph [manifest.json]");
        process::exit(2);
    }
    let input = if let Some(path) = args.first() {
        match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("read error: {e}");
                process::exit(2)
            }
        }
    } else {
        let mut s = String::new();
        if let Err(e) = io::stdin().read_to_string(&mut s) {
            eprintln!("read error: {e}");
            process::exit(2)
        }
        s
    };
    let result = serde_json::from_str::<content_addressed_build_graph::Manifest>(&input)
        .map_err(|e| e.to_string())
        .and_then(|m| content_addressed_build_graph::evaluate(&m).map_err(|e| e.to_string()))
        .and_then(|v| serde_json::to_string_pretty(&v).map_err(|e| e.to_string()));
    match result {
        Ok(output) => println!("{output}"),
        Err(error) => {
            eprintln!("evaluation error: {error}");
            process::exit(2)
        }
    }
}
