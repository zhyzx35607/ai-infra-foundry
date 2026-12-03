use minimal_fst_map::{write_artifact, BuildError, Builder, DuplicatePolicy, MappedFst};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_ARTIFACT: AtomicUsize = AtomicUsize::new(0);

struct ArtifactFile(PathBuf);

impl ArtifactFile {
    fn new() -> Self {
        let id = NEXT_ARTIFACT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::current_dir().unwrap().join(format!(
            ".minimal-fst-map-test-{}-{id}.mfst",
            std::process::id()
        )))
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for ArtifactFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn save(data: &minimal_fst_map::FstData) -> (ArtifactFile, MappedFst) {
    let file = ArtifactFile::new();
    write_artifact(file.path(), data).unwrap();
    let mapped = MappedFst::open(file.path()).unwrap();
    (file, mapped)
}

#[test]
fn factors_outputs_and_interns_equivalent_suffixes() {
    let mut builder = Builder::new(DuplicatePolicy::Reject);
    builder.push(b"ax", 10).unwrap();
    builder.push(b"bx", 11).unwrap();
    builder.push(b"cx", 99).unwrap();
    let data = builder.finish().unwrap();

    // Three identical normalized suffix subgraphs collapse to one shared path.
    assert_eq!(data.state_count(), 3);
    let (_file, mapped) = save(&data);
    assert_eq!(mapped.lookup(b"ax").unwrap(), Some(10));
    assert_eq!(mapped.lookup(b"bx").unwrap(), Some(11));
    assert_eq!(mapped.lookup(b"cx").unwrap(), Some(99));
    assert_eq!(mapped.lookup(b"dx").unwrap(), None);
}

#[test]
fn iteration_and_prefix_pages_resume_without_duplicates() {
    let mut builder = Builder::new(DuplicatePolicy::Reject);
    for (key, value) in [
        (b"".as_slice(), 0),
        (b"a".as_slice(), 5),
        (b"ab".as_slice(), 6),
        (b"ac".as_slice(), 7),
        (b"b".as_slice(), 8),
        (b"ba".as_slice(), 9),
    ] {
        builder.push(key, value).unwrap();
    }
    let data = builder.finish().unwrap();
    let (_file, mapped) = save(&data);

    let entries: Vec<_> = mapped.entries().collect();
    assert_eq!(
        entries,
        vec![
            (b"".to_vec(), 0),
            (b"a".to_vec(), 5),
            (b"ab".to_vec(), 6),
            (b"ac".to_vec(), 7),
            (b"b".to_vec(), 8),
            (b"ba".to_vec(), 9),
        ]
    );

    let first = mapped.prefix_page(b"a", None, 2).unwrap();
    assert_eq!(first, vec![(b"a".to_vec(), 5), (b"ab".to_vec(), 6)]);
    let second = mapped
        .prefix_page(b"a", first.last().map(|(key, _)| key.as_slice()), 2)
        .unwrap();
    assert_eq!(second, vec![(b"ac".to_vec(), 7)]);
    assert!(mapped.prefix_page(b"a", Some(b"ac"), 2).unwrap().is_empty());
}

#[test]
fn duplicate_policies_are_explicit_and_descending_keys_fail() {
    for (policy, expected) in [
        (DuplicatePolicy::KeepFirst, 10),
        (DuplicatePolicy::Replace, 20),
    ] {
        let mut builder = Builder::new(policy);
        builder.push(b"a", 10).unwrap();
        builder.push(b"a", 20).unwrap();
        builder.push(b"b", 30).unwrap();
        let data = builder.finish().unwrap();
        assert_eq!(data.key_count(), 2);
        let (_file, mapped) = save(&data);
        assert_eq!(mapped.lookup(b"a").unwrap(), Some(expected));
        assert_eq!(mapped.lookup(b"b").unwrap(), Some(30));
    }

    let mut builder = Builder::new(DuplicatePolicy::Reject);
    builder.push(b"a", 1).unwrap();
    assert_eq!(builder.push(b"a", 2), Err(BuildError::DuplicateKey));
    builder.push(b"b", 3).unwrap();
    assert_eq!(builder.push(b"a", 4), Err(BuildError::UnsortedKey));
    let data = builder.finish().unwrap();
    let (_file, mapped) = save(&data);
    assert_eq!(mapped.lookup(b"a").unwrap(), Some(1));
}

#[test]
fn artifact_rejects_bad_checksum_and_recomputed_bad_offsets() {
    let mut builder = Builder::new(DuplicatePolicy::Reject);
    builder.push(b"key", 7).unwrap();
    let data = builder.finish().unwrap();
    let (file, _mapped) = save(&data);
    let bytes = fs::read(file.path()).unwrap();

    let mut bad_checksum = bytes.clone();
    bad_checksum[80] ^= 1;
    assert!(match MappedFst::from_bytes(bad_checksum) {
        Err(error) => error.to_string().contains("checksum"),
        Ok(_) => false,
    });

    let mut bad_offset = bytes;
    bad_offset[56..64].copy_from_slice(&u64::MAX.to_le_bytes());
    bad_offset[72..76].fill(0);
    let checksum = crc32fast::hash(&bad_offset);
    bad_offset[72..76].copy_from_slice(&checksum.to_le_bytes());
    assert!(MappedFst::from_bytes(bad_offset).is_err());
}
