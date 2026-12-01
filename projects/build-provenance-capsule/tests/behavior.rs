use build_provenance_capsule::{create, verify, CreateOptions};
use std::{collections::BTreeMap, fs};
use tempfile::tempdir;

fn options(src: &std::path::Path, out: &std::path::Path) -> CreateOptions { CreateOptions { source_root:src.into(), output_root:out.into(), source_paths:vec!["src.txt".into()], output_paths:vec!["bin/app".into()], dependencies:vec![], parameters:BTreeMap::from([("mode".into(),"release".into())]), environment:BTreeMap::new() } }
#[test]
fn deterministic_valid_and_adversarial_inputs() {
    let a=tempdir().unwrap(); let b=tempdir().unwrap(); fs::write(a.path().join("src.txt"),b"source").unwrap(); fs::create_dir(a.path().join("bin")).unwrap(); fs::write(a.path().join("bin/app"),b"artifact").unwrap();
    let opts=options(a.path(),a.path()); let one=create(&opts).unwrap(); let two=create(&opts).unwrap(); assert_eq!(one,two); assert!(verify(&one).valid);
    let mut tampered=one.clone(); tampered[20]^=1; assert!(!verify(&tampered).valid);
    assert!(!verify(&one[..one.len()-7]).valid);
    let mut escaping=opts.clone(); escaping.source_paths=vec!["../outside".into()]; assert!(create(&escaping).is_err());
    #[cfg(unix)] { use std::os::unix::fs::symlink; symlink("/etc/passwd",b.path().join("src.txt")).unwrap(); let mut linked=options(b.path(),a.path()); assert!(create(&linked).is_err()); linked.source_paths=vec!["/etc/passwd".into()]; assert!(create(&linked).is_err()); }
}
