use checkpoint_delta_transfer::{
    create_manifest, plan, verify, ChunkingConfig, Limits, SourceIdentity,
};
use std::io::Cursor;

fn manifest(data: &[u8]) -> checkpoint_delta_transfer::Manifest {
    create_manifest(
        Cursor::new(data),
        SourceIdentity {
            name: "fixture".into(),
            size: data.len() as u64,
            modified_unix_ns: None,
        },
        ChunkingConfig {
            min: 256,
            average: 512,
            max: 2048,
        },
        Limits::default(),
    )
    .unwrap()
}
fn patterned(size: usize) -> Vec<u8> {
    (0..size).map(|i| ((i * 31 + i / 97) % 251) as u8).collect()
}

#[test]
fn identical_modified_and_shifted_plans_reuse_and_verify() {
    let original = patterned(80_000);
    let identical = manifest(&original);
    let same_plan = plan(&identical, &manifest(&original), Limits::default()).unwrap();
    assert_eq!(same_plan.transfer_bytes, 0);
    let mut modified = original.clone();
    for b in &mut modified[30_000..30_500] {
        *b ^= 0x55;
    }
    let changed = manifest(&modified);
    let changed_plan = plan(&changed, &identical, Limits::default()).unwrap();
    assert!(changed_plan.reusable_bytes > 0);
    assert!(changed_plan.transfer_bytes < changed_plan.source_bytes);
    let mut shifted = vec![0xA7; 777];
    shifted.extend_from_slice(&original);
    let shifted_manifest = manifest(&shifted);
    let shifted_plan = plan(&shifted_manifest, &identical, Limits::default()).unwrap();
    assert!(
        shifted_plan.reusable_bytes > original.len() as u64 * 3 / 4,
        "{:#?}",
        shifted_plan
    );
    verify(Cursor::new(&original), &identical, Limits::default()).unwrap();
    verify(Cursor::new(&modified), &changed, Limits::default()).unwrap();
    verify(Cursor::new(&shifted), &shifted_manifest, Limits::default()).unwrap();
}

#[test]
fn rejects_malformed_manifest_and_oversized_input() {
    let m = manifest(b"payload");
    let mut broken = m.clone();
    broken.chunks[0].digest = "xyz".into();
    assert!(plan(&m, &broken, Limits::default()).is_err());
    let id = SourceIdentity {
        name: "too-big".into(),
        size: 9,
        modified_unix_ns: None,
    };
    let limits = Limits {
        max_input_bytes: 8,
        max_chunks: 10,
    };
    assert!(create_manifest(
        Cursor::new(b"123456789"),
        id,
        ChunkingConfig {
            min: 2,
            average: 4,
            max: 8
        },
        limits
    )
    .is_err());
}

#[test]
fn verifier_detects_corruption_and_trailing_bytes() {
    let m = manifest(b"original bytes");
    assert!(verify(Cursor::new(b"changed bytes!"), &m, Limits::default()).is_err());
    assert!(verify(Cursor::new(b"original bytes!"), &m, Limits::default()).is_err());
}
