use bm25_index_rs::{build_jsonl, BuildOptions, Index};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

fn scratch() -> PathBuf {
    std::env::temp_dir().join(format!(
        "bm25-test-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn segmented_index_matches_hand_computed_bm25_after_reopen() {
    let root = scratch();
    fs::create_dir_all(&root).unwrap();
    let input = root.join("docs.jsonl");
    fs::write(&input,"{\"id\":\"a\",\"text\":\"apple apple banana\"}\n{\"id\":\"b\",\"text\":\"apple banana banana\"}\n{\"id\":\"c\",\"text\":\"banana\"}\n").unwrap();
    let options = BuildOptions {
        segment_docs: 1,
        ..BuildOptions::default()
    };
    build_jsonl(&input, root.join("idx"), &options).unwrap();
    let idx = Index::open(root.join("idx")).unwrap();
    let hits = idx.search("apple", 10, 1.2, 0.75).unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    let n = 3.0_f64;
    let df = 2.0_f64;
    let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
    let avg = 7.0 / 3.0;
    let expected_a = idf * (2.0 * 2.2) / (2.0 + 1.2 * (1.0 - 0.75 + 0.75 * 3.0 / avg));
    let expected_b = idf * (1.0 * 2.2) / (1.0 + 1.2 * (1.0 - 0.75 + 0.75 * 3.0 / avg));
    assert!((hits[0].score - expected_a).abs() < 1e-12);
    assert!((hits[1].score - expected_b).abs() < 1e-12);
    assert_eq!(hits[0].attribution[0].term, "apple");
    drop(idx);
    let reopened = Index::open(root.join("idx")).unwrap();
    assert_eq!(
        reopened
            .search("apple", 10, 1.2, 0.75)
            .unwrap()
            .iter()
            .map(|h| &h.id)
            .collect::<Vec<_>>(),
        vec![&"a".to_string(), &"b".to_string()]
    );
    fs::remove_dir_all(root).unwrap();
}
