use safetensors_layout_inspector::{inspect_path, Limits};
fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_default();
    let path = args.next().unwrap_or_default();
    if !["inspect", "strict"].contains(&mode.as_str()) || path.is_empty() {
        eprintln!("usage: safetensors-layout-inspector <inspect|strict> <file> [--hash]");
        std::process::exit(2)
    }
    let hash = args.any(|a| a == "--hash");
    let limits = Limits {
        strict: mode == "strict",
        hash_payloads: hash,
        ..Limits::default()
    };
    match inspect_path(path, limits) {
        Ok(r) => {
            println!("{}", serde_json::to_string_pretty(&r).unwrap());
            if mode == "strict" && !r.valid {
                std::process::exit(1)
            }
        }
        Err(e) => {
            println!(
                "{{\"valid\":false,\"diagnostics\":[{}]}}",
                serde_json::to_string(&e.to_string()).unwrap()
            );
            std::process::exit(1)
        }
    }
}
