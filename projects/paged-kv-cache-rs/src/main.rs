fn main() {
    if let Err(error) = paged_kv_cache::simulator::run_cli() {
        eprintln!("simulator failed: {error}");
        std::process::exit(1);
    }
}
