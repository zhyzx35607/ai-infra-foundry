use wasm_snapshot_diff::{
    compat::validate_compatible,
    patch::{apply_patch, diff_snapshots, PageEncoding, ZeroRun},
    schema::{
        DataSegment, DataSegmentMode, GlobalState, GlobalValue, HostHandle, MemoryPage,
        MemorySnapshot, ModuleIdentity, Snapshot, TableElementType, TableEntry, TableSnapshot,
    },
    Limits, PAGE_SIZE,
};

fn snapshot(page: Vec<u8>, global_value: u64, dropped: bool, handle_state: Vec<u8>) -> Snapshot {
    Snapshot {
        format_version: 1,
        module: ModuleIdentity {
            fingerprint: "ab".repeat(32),
            name: Some("fixture".into()),
        },
        memory: MemorySnapshot {
            index: 0,
            page_size: PAGE_SIZE as u64,
            minimum_pages: 1,
            maximum_pages: Some(4),
            pages: vec![MemoryPage {
                index: 0,
                bytes: page,
            }],
        },
        globals: vec![GlobalState {
            index: 0,
            name: Some("counter".into()),
            mutable: true,
            value: GlobalValue::I64(global_value),
        }],
        tables: vec![TableSnapshot {
            index: 0,
            element_type: TableElementType::ExternRef,
            minimum: 1,
            maximum: Some(8),
            entries: vec![TableEntry::HostHandle("timer-1".into())],
        }],
        data_segments: vec![DataSegment {
            index: 0,
            mode: DataSegmentMode::Passive,
            memory_index: None,
            offset: None,
            dropped,
            bytes: vec![0x53, 0x4e],
        }],
        handles: vec![HostHandle {
            id: "timer-1".into(),
            owner: "runtime".into(),
            kind: "timer".into(),
            transferable: true,
            state: handle_state,
        }],
    }
}

#[test]
fn sparse_page_patch_restores_all_state_byte_for_byte() {
    let mut original = vec![0; PAGE_SIZE];
    let mut changed = original.clone();
    changed[100] = 0x41;
    changed[50_000] = 0x42;
    original[20_000] = 0x7f;

    let before = snapshot(original, 7, false, vec![1, 2]);
    let after = snapshot(changed, 9, true, vec![8, 9]);
    let patch = diff_snapshots(&before, &after).unwrap();

    assert_eq!(patch.pages.len(), 1);
    assert!(matches!(&patch.pages[0].encoding, PageEncoding::ZeroRun(_)));
    assert_eq!(patch.estimate.changed_pages, 1);
    assert_eq!(
        patch.estimate.serialized_json_bytes as usize,
        serde_json::to_vec(&patch).unwrap().len()
    );
    assert_eq!(apply_patch(&before, &patch).unwrap(), after);
}

#[test]
fn compatibility_and_bounded_restore_reject_drift_and_malformed_patches() {
    let before = snapshot(vec![0; PAGE_SIZE], 7, false, vec![1]);
    let mut wrong_module = before.clone();
    wrong_module.module.fingerprint = "cd".repeat(32);
    let report = validate_compatible(&before, &wrong_module);
    assert!(!report.compatible);
    assert!(report
        .diagnostics
        .iter()
        .any(|message| message.contains("module fingerprint differs")));
    assert!(diff_snapshots(&before, &wrong_module).is_err());

    let tiny_limits = Limits {
        max_snapshot_bytes: 64,
        ..Limits::default()
    };
    assert!(before.validate(&tiny_limits).is_err());

    let mut after_page = vec![0; PAGE_SIZE];
    after_page[11] = 1;
    let after = snapshot(after_page, 7, false, vec![1]);
    let mut patch = diff_snapshots(&before, &after).unwrap();
    patch.pages[0].encoding = PageEncoding::ZeroRun(vec![ZeroRun {
        skip: PAGE_SIZE as u64,
        bytes: vec![1],
    }]);
    assert!(apply_patch(&before, &patch).is_err());
}
