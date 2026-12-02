use std::io::{self, Read};
use transactional_outbox_engine::Engine;

fn main() {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("read error: {e}");
        std::process::exit(2)
    }
    match Engine::recover(&input) {
        Ok(engine) => println!(
            "{}",
            serde_json::to_string(&engine.summary()).expect("summary serializes")
        ),
        Err(error) => {
            eprintln!("invalid trace: {error}");
            std::process::exit(1)
        }
    }
}
