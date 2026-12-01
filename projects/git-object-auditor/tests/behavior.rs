use git_object_auditor::{apply_delta, git_oid, parse_index, parse_pack, resolve};
use std::process::Command;

#[test]
fn delta_copy_and_insert_produce_exact_target() {
    // base="abc", target="abXc": copy first two, insert X, copy final byte.
    assert_eq!(
        apply_delta(b"abc", &[3, 4, 0x91, 0, 2, 1, b'X', 0x92, 2, 1]).unwrap(),
        b"abXc"
    );
}

#[test]
fn generated_git_pack_round_trips_through_parser() {
    let dir = std::env::temp_dir().join(format!("git-auditor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    git(&["init", "-q"]);
    git(&["config", "user.name", "Fixture"]);
    git(&["config", "user.email", "fixture@example.invalid"]);
    for i in 0..4 {
        std::fs::write(
            dir.join("blob.txt"),
            format!("{}\n", "same data ".repeat(20) + &i.to_string()),
        )
        .unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "fixture"]);
    }
    git(&["repack", "-adq"]);
    let packpath = std::fs::read_dir(dir.join(".git/objects/pack"))
        .unwrap()
        .map(Result::unwrap)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "pack"))
        .unwrap();
    let idxpath = packpath.with_extension("idx");
    let pack = std::fs::read(packpath).unwrap();
    let idx = std::fs::read(&idxpath).unwrap();
    let entries = parse_index(&idx).unwrap();
    let parsed = parse_pack(&pack).unwrap();
    let (verified, errors) = resolve(&parsed.objects, &entries);
    assert!(
        errors.is_empty(),
        "{errors:?}; parsed={} index={}",
        parsed.objects.len(),
        entries.len()
    );
    assert_eq!(
        verified.len(),
        entries.len(),
        "pack offsets={:?} index offsets={:?}",
        parsed.objects.iter().map(|o| o.offset).collect::<Vec<_>>(),
        entries.iter().map(|e| e.offset).collect::<Vec<_>>()
    );
    let verify = git(&["verify-pack", "-v", idxpath.to_str().unwrap()]);
    let expected = String::from_utf8(verify)
        .unwrap()
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|w| w.len() == 40 && w.bytes().all(|b| b.is_ascii_hexdigit()))
        .count();
    assert_eq!(verified.len(), expected);
    let mut corrupt = pack;
    let n = corrupt.len();
    corrupt[n - 1] ^= 1;
    assert_eq!(parse_pack(&corrupt).unwrap_err().code, "PACK_CHECKSUM");
    let _ = git_oid(3, b"known");
    std::fs::remove_dir_all(dir).unwrap();
}
