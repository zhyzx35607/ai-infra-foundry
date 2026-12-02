use std::fs;
use std::process::Command;
use tensor_checkpoint_container::{Limits, Writer};

fn temp_path(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("tensor-container-{label}-{}", std::process::id()))
}

#[test]
fn cli_lists_verifies_extracts_and_rejects_bad_files() {
    let archive_path = temp_path("archive");
    let output_path = temp_path("output");
    let mut writer = Writer::new(Vec::new(), Limits::default()).unwrap();
    writer
        .add_tensor("weights", "u8", &[8], 8, &b"abcdefgh"[..])
        .unwrap();
    writer
        .add_tensor("bias", "u8", &[2], 2, &b"xy"[..])
        .unwrap();
    fs::write(&archive_path, writer.finish().unwrap()).unwrap();

    let binary = env!("CARGO_BIN_EXE_tensor-checkpoint");
    let listing = Command::new(binary)
        .args(["list", archive_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(listing.status.success());
    assert!(String::from_utf8_lossy(&listing.stdout).contains("weights"));
    assert!(Command::new(binary)
        .args(["verify", archive_path.to_str().unwrap()])
        .status()
        .unwrap()
        .success());
    assert!(Command::new(binary)
        .args([
            "extract",
            archive_path.to_str().unwrap(),
            "weights",
            output_path.to_str().unwrap(),
            "--range",
            "2:3"
        ])
        .status()
        .unwrap()
        .success());
    assert_eq!(fs::read(&output_path).unwrap(), b"cde");
    assert!(!Command::new(binary)
        .args([
            "list",
            archive_path.to_str().unwrap(),
            "--max-file-bytes",
            "4"
        ])
        .status()
        .unwrap()
        .success());

    let mut corrupt = fs::read(&archive_path).unwrap();
    corrupt[12] ^= 1;
    fs::write(&archive_path, corrupt).unwrap();
    assert!(!Command::new(binary)
        .args(["verify", archive_path.to_str().unwrap()])
        .status()
        .unwrap()
        .success());

    fs::write(&archive_path, b"TENSOR01").unwrap();
    assert!(!Command::new(binary)
        .args(["list", archive_path.to_str().unwrap()])
        .status()
        .unwrap()
        .success());
    fs::remove_file(archive_path).unwrap();
    fs::remove_file(output_path).unwrap();
}
