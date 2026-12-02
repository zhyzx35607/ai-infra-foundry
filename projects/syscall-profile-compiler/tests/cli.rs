use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_syscall-profile-compiler"))
}

#[test]
fn fixture_profile_compile_and_limits() {
    let fixture = format!("{}/fixtures/trace.jsonl", env!("CARGO_MANIFEST_DIR"));
    let profile = bin().args(["profile", &fixture]).output().unwrap();
    assert!(profile.status.success());
    let json: serde_json::Value = serde_json::from_slice(&profile.stdout).unwrap();
    assert_eq!(json["events"], 5);
    assert_eq!(
        json["diagnostics"][0]["message"],
        "unknown syscall mystery for x86_64"
    );
    let compile = bin()
        .args(["compile", &fixture, "--arch", "x86_64"])
        .output()
        .unwrap();
    assert!(compile.status.success());
    let plan: serde_json::Value = serde_json::from_slice(&compile.stdout).unwrap();
    let ins = plan["instructions"].as_array().unwrap();
    assert_eq!(ins[0]["code"], 32);
    assert_eq!(ins.last().unwrap()["code"], 6);
    for (index, instruction) in ins.iter().enumerate().filter(|(_, i)| i["code"] == 21) {
        for field in ["jt", "jf"] {
            assert!(index + 1 + (instruction[field].as_u64().unwrap() as usize) < ins.len());
        }
    }
    let bounded = bin()
        .args(["compile", &fixture, "--max-insns", "1"])
        .output()
        .unwrap();
    assert!(!bounded.status.success());
    assert!(String::from_utf8_lossy(&bounded.stderr).contains("exceeds limit"));
}

#[test]
fn deterministic_output() {
    let fixture = format!("{}/fixtures/trace.jsonl", env!("CARGO_MANIFEST_DIR"));
    let a = bin().args(["profile", &fixture]).output().unwrap();
    let b = bin().args(["profile", &fixture]).output().unwrap();
    assert_eq!(a.stdout, b.stdout);
}
