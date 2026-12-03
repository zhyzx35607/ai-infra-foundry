use std::io::Cursor;
use tokenizer_bpe_rs::{format, train};

#[test]
fn checksummed_artifact_round_trips_and_rejects_tampering() {
    let corpus = vec![b"abab abab".to_vec(), "naïve café 🦀".as_bytes().to_vec()];
    let artifact = train(&corpus, 280, 2);
    let mut encoded = Vec::new();
    format::save(&artifact, &mut encoded).unwrap();
    let loaded = format::load(Cursor::new(&encoded)).unwrap();
    assert_eq!(loaded, artifact);
    assert_eq!(
        loaded
            .decode(&loaded.encode("naïve café 🦀".as_bytes()))
            .unwrap(),
        "naïve café 🦀".as_bytes()
    );

    let mut tampered: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    tampered["checksum"] = serde_json::json!(format!("sha256:{}", "0".repeat(64)));
    assert!(format::load(Cursor::new(serde_json::to_vec(&tampered).unwrap())).is_err());

    tampered["unexpected"] = serde_json::Value::Null;
    assert!(format::load(Cursor::new(serde_json::to_vec(&tampered).unwrap())).is_err());

    tampered.as_object_mut().unwrap().remove("unexpected");
    tampered["payload"]["unexpected"] = serde_json::Value::Null;
    assert!(format::load(Cursor::new(serde_json::to_vec(&tampered).unwrap())).is_err());
}

#[test]
fn unicode_falls_back_to_exact_utf8_bytes_and_tie_breaks_lexically() {
    let empty_merge_artifact = train(&[], 256, 1);
    let text = "λ🙂";
    let expected: Vec<u32> = text
        .as_bytes()
        .iter()
        .map(|byte| u32::from(*byte))
        .collect();
    assert_eq!(empty_merge_artifact.encode(text.as_bytes()), expected);
    assert_eq!(
        empty_merge_artifact.decode(&expected).unwrap(),
        text.as_bytes()
    );

    let tied = train(&[b"ab".to_vec(), b"ac".to_vec()], 257, 1);
    assert_eq!(tied.merges[0].left, b'a' as u32);
    assert_eq!(tied.merges[0].right, b'b' as u32);
    assert_eq!(tied.merges[0].id, 256);
}
