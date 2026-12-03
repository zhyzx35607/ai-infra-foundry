use vectorized_hash_join::{
    hash_join, project_payload, BuildStrategy, Column, ColumnData, JoinKind, JoinOptions,
    NullKeyPolicy, RowOrder, ValidityMask,
};

fn int_keys(name: &str, values: Vec<i64>) -> Column {
    Column::all_valid(name, ColumnData::I64(values))
}

fn pairs(result: &vectorized_hash_join::JoinResult) -> Vec<(Option<usize>, Option<usize>)> {
    result
        .selection
        .left
        .iter()
        .copied()
        .zip(result.selection.right.iter().copied())
        .collect()
}

#[test]
fn duplicate_keys_keep_stable_probe_and_build_order_across_batches() {
    let left = int_keys("left_key", vec![2, 1, 2]);
    let right = int_keys("right_key", vec![2, 2, 1]);
    let options = JoinOptions {
        probe_batch_width: 2,
        ..JoinOptions::default()
    };

    let result = hash_join(&left, &right, options).unwrap();
    assert_eq!(
        pairs(&result),
        vec![
            (Some(0), Some(0)),
            (Some(0), Some(1)),
            (Some(1), Some(2)),
            (Some(2), Some(0)),
            (Some(2), Some(1)),
        ]
    );
    assert_eq!(result.diagnostics.matched_pairs, 5);
    assert_eq!(result.diagnostics.output_rows, 5);
    assert_eq!(result.diagnostics.distinct_build_keys, 2);
    assert_eq!(result.diagnostics.duplicate_build_rows, 1);
    assert_eq!(result.diagnostics.probe_batches, 2);
    assert_eq!(result.diagnostics.build_strategy, BuildStrategy::Hash);

    let build_first = hash_join(
        &left,
        &right,
        JoinOptions {
            row_order: RowOrder::BuildThenProbe,
            ..JoinOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        pairs(&build_first),
        vec![
            (Some(0), Some(0)),
            (Some(2), Some(0)),
            (Some(0), Some(1)),
            (Some(2), Some(1)),
            (Some(1), Some(2)),
        ]
    );

    let single_key_left = int_keys("left_key", vec![5, 5]);
    let single_key_right = int_keys("right_key", vec![5, 5, 5]);
    let compact = hash_join(&single_key_left, &single_key_right, JoinOptions::default()).unwrap();
    assert_eq!(compact.diagnostics.build_strategy, BuildStrategy::Linear);
    assert_eq!(compact.diagnostics.matched_pairs, 6);
}

#[test]
fn null_key_policy_controls_full_join_matches_and_unmatched_rows() {
    let left = Column::new(
        "left_key",
        ColumnData::I64(vec![7, 8, 9]),
        ValidityMask::from_bools(&[true, false, true]),
    )
    .unwrap();
    let right = Column::new(
        "right_key",
        ColumnData::I64(vec![8, 9, 7]),
        ValidityMask::from_bools(&[false, true, true]),
    )
    .unwrap();

    let never_match = hash_join(
        &left,
        &right,
        JoinOptions {
            kind: JoinKind::Full,
            null_key_policy: NullKeyPolicy::NeverMatch,
            ..JoinOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        pairs(&never_match),
        vec![
            (Some(0), Some(2)),
            (Some(1), None),
            (Some(2), Some(1)),
            (None, Some(0)),
        ]
    );
    assert_eq!(never_match.diagnostics.null_left_rows, 1);
    assert_eq!(never_match.diagnostics.null_right_rows, 1);
    assert_eq!(never_match.diagnostics.unmatched_left_rows, 1);
    assert_eq!(never_match.diagnostics.unmatched_right_rows, 1);

    let projected = project_payload(
        &[Column::all_valid(
            "left_payload",
            ColumnData::Bytes(vec![b"L7".to_vec(), b"L-null".to_vec(), b"L9".to_vec()]),
        )],
        &[Column::all_valid(
            "right_payload",
            ColumnData::Bytes(vec![b"R-null".to_vec(), b"R9".to_vec(), b"R7".to_vec()]),
        )],
        &never_match.selection,
    )
    .unwrap();
    let ColumnData::Bytes(left_payload) = &projected[0].data else {
        panic!("left byte payload retained its type");
    };
    let ColumnData::Bytes(right_payload) = &projected[1].data else {
        panic!("right byte payload retained its type");
    };
    assert_eq!(left_payload[0].as_slice(), b"L7");
    assert_eq!(right_payload[0].as_slice(), b"R7");
    assert!(projected[0].validity.is_valid(1));
    assert!(!projected[1].validity.is_valid(1));
    assert!(!projected[0].validity.is_valid(3));
    assert!(projected[1].validity.is_valid(3));

    let match_nulls = hash_join(
        &left,
        &right,
        JoinOptions {
            kind: JoinKind::Full,
            null_key_policy: NullKeyPolicy::MatchNulls,
            ..JoinOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        pairs(&match_nulls),
        vec![(Some(0), Some(2)), (Some(1), Some(0)), (Some(2), Some(1)),]
    );
    assert_eq!(match_nulls.diagnostics.unmatched_left_rows, 0);
    assert_eq!(match_nulls.diagnostics.unmatched_right_rows, 0);
}

#[test]
fn byte_slice_keys_match_by_contents_and_left_join_preserves_missing_rows() {
    let left = Column::all_valid(
        "left_key",
        ColumnData::Bytes(vec![b"alpha".to_vec(), b"\0x".to_vec(), b"absent".to_vec()]),
    );
    let right = Column::all_valid(
        "right_key",
        ColumnData::Bytes(vec![b"beta".to_vec(), b"alpha".to_vec(), b"\0x".to_vec()]),
    );

    let result = hash_join(
        &left,
        &right,
        JoinOptions {
            kind: JoinKind::Left,
            ..JoinOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        pairs(&result),
        vec![(Some(0), Some(1)), (Some(1), Some(2)), (Some(2), None),]
    );
    assert_eq!(result.diagnostics.unmatched_left_rows, 1);
    assert_eq!(result.diagnostics.unmatched_right_rows, 1);
}

#[test]
fn floating_keys_normalize_signed_zero_and_keep_nan_nonmatching() {
    let left = Column::all_valid("left_key", ColumnData::F64(vec![-0.0, f64::NAN]));
    let right = Column::all_valid("right_key", ColumnData::F64(vec![0.0, f64::NAN]));

    let result = hash_join(
        &left,
        &right,
        JoinOptions {
            kind: JoinKind::Full,
            ..JoinOptions::default()
        },
    )
    .unwrap();

    assert_eq!(
        pairs(&result),
        vec![(Some(0), Some(0)), (Some(1), None), (None, Some(1))]
    );
    assert_eq!(result.diagnostics.null_left_rows, 0);
    assert_eq!(result.diagnostics.null_right_rows, 0);
}
