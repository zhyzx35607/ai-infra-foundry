use std::{env, fs, process::Command};
fn cmd(root: &std::path::Path, args: &[&str]) {
    let s = Command::new("git")
        .args(args)
        .current_dir(root)
        .status()
        .expect("git available");
    assert!(s.success(), "git {:?} failed", args)
}
fn main() {
    let out = env::args()
        .nth(1)
        .unwrap_or_else(|| "fixtures/generated".into());
    let root = std::path::PathBuf::from(out);
    if root.exists() {
        fs::remove_dir_all(&root).expect("clear fixture")
    }
    fs::create_dir_all(&root).expect("create fixture");
    cmd(&root, &["init", "-q"]);
    cmd(&root, &["config", "user.name", "Fixture Generator"]);
    cmd(&root, &["config", "user.email", "fixture@example.invalid"]);
    for i in 0..32 {
        let body = format!(
            "deterministic object {i:03}\n{}\n",
            "shared-content-".repeat(50)
        );
        fs::write(root.join(format!("object-{i:03}.txt")), body).unwrap();
        cmd(&root, &["add", "."]);
        cmd(&root, &["commit", "-qm", &format!("fixture {i:03}")]);
    }
    cmd(&root, &["repack", "-adq"]);
    let packdir = root.join(".git/objects/pack");
    let pack = fs::read_dir(&packdir)
        .unwrap()
        .map(Result::unwrap)
        .find(|e| e.path().extension().is_some_and(|x| x == "pack"))
        .unwrap()
        .path();
    let idx = pack.with_extension("idx");
    fs::copy(&pack, root.join("fixture.pack")).unwrap();
    fs::copy(&idx, root.join("fixture.idx")).unwrap();
    let mut corrupt = fs::read(&pack).unwrap();
    let n = corrupt.len();
    if n > 24 {
        corrupt[n / 2] ^= 1;
    }
    fs::write(root.join("corrupt.pack"), corrupt).unwrap();
    println!("{}", root.display());
}
