use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};

fn invoke(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wasm-snapshot-diff"))
        .args(arguments)
        .output()
        .expect("run snapshot CLI")
}

#[test]
fn cli_generates_diffs_restores_and_rejects_incompatible_or_oversized_inputs() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let work = root
        .join("target")
        .join(format!("cli-behavior-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).unwrap();
    let fixtures = work.join("fixtures");
    let fixtures_arg = fixtures.to_str().unwrap();

    let generated = invoke(&["fixtures", fixtures_arg]);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );

    let before = fixtures.join("before.json");
    let after = fixtures.join("after.json");
    let patch = work.join("patch.json");
    let restored = work.join("restored.json");
    let before_arg = before.to_str().unwrap();
    let after_arg = after.to_str().unwrap();
    let patch_arg = patch.to_str().unwrap();
    let restored_arg = restored.to_str().unwrap();

    let diff = invoke(&["diff", before_arg, after_arg, "--output", patch_arg]);
    assert!(
        diff.status.success(),
        "{}",
        String::from_utf8_lossy(&diff.stderr)
    );
    assert_eq!(
        fs::read(&patch).unwrap(),
        fs::read(fixtures.join("patch.json")).unwrap()
    );

    let apply = invoke(&["apply", before_arg, patch_arg, "--output", restored_arg]);
    assert!(
        apply.status.success(),
        "{}",
        String::from_utf8_lossy(&apply.stderr)
    );
    assert_eq!(fs::read(&restored).unwrap(), fs::read(after).unwrap());

    let inspect_binary = invoke(&["inspect", fixtures.join("before.wsnap").to_str().unwrap()]);
    assert!(inspect_binary.status.success());

    let incompatible_path = fixtures.join("incompatible.json");
    let incompatible_output = invoke(&["diff", before_arg, incompatible_path.to_str().unwrap()]);
    assert!(!incompatible_output.status.success());
    assert!(String::from_utf8_lossy(&incompatible_output.stderr).contains("memory maximum differs"));

    let oversized = work.join("oversized.json");
    fs::write(&oversized, vec![b' '; 33]).unwrap();
    let oversized_output = invoke(&[
        "--max-input-bytes",
        "32",
        "inspect",
        oversized.to_str().unwrap(),
    ]);
    assert!(!oversized_output.status.success());
    assert!(String::from_utf8_lossy(&oversized_output.stderr).contains("exceeds 32 bytes"));

    fs::remove_dir_all(work).unwrap();
}
