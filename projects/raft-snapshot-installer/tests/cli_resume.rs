use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "raft-snapshot-cli-test-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_resumes_durable_chunks_in_a_second_process() {
    let temp = TempDir::new();
    let fixture = temp.0.join("snapshot.json");
    let state = "raft-state-".repeat(32);
    fs::write(
        &fixture,
        serde_json::to_vec(&serde_json::json!({
            "last_included_index": 17,
            "last_included_term": 4,
            "chunk_size": 16,
            "state": state,
        }))
        .unwrap(),
    )
    .unwrap();

    let first = Command::new(env!("CARGO_BIN_EXE_raft-snapshot-installer"))
        .args([
            "simulate",
            fixture.to_str().unwrap(),
            "--interrupt-after",
            "3",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let interrupted: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(interrupted["status"], "interrupted");
    assert_eq!(interrupted["received_chunks"], 3);
    assert!(interrupted["total_chunks"].as_u64().unwrap() > 3);
    assert_eq!(interrupted["installed"], false);
    let current = temp.0.join(".snapshot-installer-state/current");
    assert!(!current.exists());

    let second = Command::new(env!("CARGO_BIN_EXE_raft-snapshot-installer"))
        .args(["simulate", fixture.to_str().unwrap(), "--resume", "--json"])
        .output()
        .unwrap();
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let resumed: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(resumed["status"], "installed");
    assert_eq!(resumed["resumed"], true);
    assert_eq!(resumed["received_chunks"], resumed["total_chunks"]);
    assert!(current.exists());
}
