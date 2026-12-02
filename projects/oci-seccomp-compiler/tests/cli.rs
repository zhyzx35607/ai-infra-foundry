use std::{fs, process::Command};

fn fixture(name: &str) -> String {
    fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn cli_is_deterministic_and_rejects_unresolved_syscalls_without_output() {
    let bin = env!("CARGO_BIN_EXE_oci-seccomp-compiler");
    let valid = fixture("valid.json");
    let a = Command::new(bin)
        .arg("compile")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    let mut a = a;
    a.stdin.take().unwrap().write_all(valid.as_bytes()).unwrap();
    let out_a = a.wait_with_output().unwrap();
    let mut b = Command::new(bin)
        .arg("compile")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    b.stdin.take().unwrap().write_all(valid.as_bytes()).unwrap();
    let out_b = b.wait_with_output().unwrap();
    assert!(out_a.status.success() && out_b.status.success());
    assert_eq!(out_a.stdout, out_b.stdout);
    let mut inspect = Command::new(bin)
        .arg("inspect")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    inspect
        .stdin
        .take()
        .unwrap()
        .write_all(&out_a.stdout)
        .unwrap();
    let summary = inspect.wait_with_output().unwrap();
    assert!(summary.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&summary.stdout).unwrap();
    assert_eq!(parsed["syscall_count"], 8);
    let mut bad = Command::new(bin)
        .arg("compile")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    bad.stdin
        .take()
        .unwrap()
        .write_all(fixture("invalid.json").as_bytes())
        .unwrap();
    let output = bad.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("UNKNOWN_SYSCALL"));
}
