fn main() {
    if let Err(error) = raft_snapshot_installer::cli::run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
