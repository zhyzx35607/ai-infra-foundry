use columnar_aggregate_kernel::{
    execute, scalar_reference, AggregateSpec, AggregateValue, Batch, Column, DictionaryColumn,
    Float64Column, FloatResult, GroupByError, GroupByOptions, GroupByStrategy, Int64Column,
    ScalarValue, Validity,
};

fn sample_batch() -> Batch {
    Batch::new(vec![
        Column::Int64(Int64Column::from_optional([
            Some(2),
            None,
            Some(2),
            None,
            Some(3),
        ])),
        Column::Int64(Int64Column::from_optional([
            Some(10),
            Some(20),
            None,
            None,
            Some(8),
        ])),
        Column::Utf8(
            DictionaryColumn::from_optional_strings([Some("a"), None, Some("a"), Some("a"), None])
                .unwrap(),
        ),
        Column::Float64(Float64Column::from_optional([
            Some(1.25),
            None,
            Some(2.75),
            None,
            None,
        ])),
    ])
    .unwrap()
}

fn float_sum(value: &AggregateValue) -> Option<f64> {
    match value {
        AggregateValue::FloatSum(value) => value.map(FloatResult::get),
        _ => panic!("expected a floating-point sum"),
    }
}

fn mean(value: &AggregateValue) -> Option<f64> {
    match value {
        AggregateValue::Mean(value) => value.map(FloatResult::get),
        _ => panic!("expected a mean"),
    }
}

#[test]
fn hash_sort_and_reference_agree_with_sql_null_semantics() {
    let batch = sample_batch();
    let specs = [
        AggregateSpec::count_rows(),
        AggregateSpec::count(1),
        AggregateSpec::sum(1),
        AggregateSpec::min(1),
        AggregateSpec::max(1),
        AggregateSpec::mean(1),
        AggregateSpec::distinct_count(2),
        AggregateSpec::sum(3),
        AggregateSpec::mean(3),
    ];
    let reference = scalar_reference(&batch, &[0], &specs, GroupByOptions::default()).unwrap();
    let hash = execute(
        &batch,
        &[0],
        &specs,
        GroupByOptions {
            strategy: GroupByStrategy::Hash,
            ..GroupByOptions::default()
        },
    )
    .unwrap();
    let sorted = execute(
        &batch,
        &[0],
        &specs,
        GroupByOptions {
            strategy: GroupByStrategy::Sort,
            ..GroupByOptions::default()
        },
    )
    .unwrap();

    for result in [&hash, &sorted] {
        assert_eq!(result.groups, reference.groups);
        assert_eq!(result.aggregates, reference.aggregates);
        assert_eq!(result.serialized_keys, reference.serialized_keys);
    }
    assert_eq!(hash.stats.groups, 3);
    assert_eq!(hash.stats.distinct_values, 2);
    assert_eq!(hash.groups[0], [None]);
    assert_eq!(
        hash.groups[1],
        [Some(columnar_aggregate_kernel::ScalarValue::Int64(2))]
    );

    assert_eq!(hash.aggregates[0][0], AggregateValue::CountRows(2));
    assert_eq!(hash.aggregates[0][2], AggregateValue::IntegerSum(Some(20)));
    assert_eq!(hash.aggregates[0][6], AggregateValue::DistinctCount(1));
    assert_eq!(hash.aggregates[0][7], AggregateValue::FloatSum(None));
    assert_eq!(hash.aggregates[1][2], AggregateValue::IntegerSum(Some(10)));
    assert_eq!(
        hash.aggregates[1][4],
        AggregateValue::Max(Some(columnar_aggregate_kernel::ScalarValue::Int64(10),))
    );
    assert_eq!(float_sum(&hash.aggregates[1][7]), Some(4.0));
    assert_eq!(mean(&hash.aggregates[1][8]), Some(2.0));
    assert_eq!(hash.aggregates[2][6], AggregateValue::DistinctCount(0));
}

#[test]
fn slicing_and_spill_free_limits_are_checked() {
    let batch = sample_batch();
    let slice = batch.slice(1, 3).unwrap();
    assert_eq!(slice.row_count(), 3);
    assert_eq!(slice.column(0).unwrap().value(0), None);
    assert_eq!(
        slice.column(2).unwrap().value(1),
        Some(ScalarValue::Utf8("a".to_owned()))
    );
    assert_eq!(slice.column(3).unwrap().value(2), None);

    for strategy in [GroupByStrategy::Hash, GroupByStrategy::Sort] {
        let error = execute(
            &batch,
            &[0],
            &[AggregateSpec::count_rows()],
            GroupByOptions {
                strategy,
                max_groups: Some(2),
                ..GroupByOptions::default()
            },
        )
        .unwrap_err();
        assert_eq!(error, GroupByError::GroupLimitExceeded { limit: 2 });

        let error = execute(
            &batch,
            &[0],
            &[AggregateSpec::distinct_count(2)],
            GroupByOptions {
                strategy,
                max_distinct_values: Some(1),
                ..GroupByOptions::default()
            },
        )
        .unwrap_err();
        assert_eq!(error, GroupByError::DistinctLimitExceeded { limit: 1 });
    }

    let error = execute(
        &batch,
        &[0],
        &[AggregateSpec::count_rows()],
        GroupByOptions {
            max_rows: Some(batch.row_count() - 1),
            ..GroupByOptions::default()
        },
    )
    .unwrap_err();
    assert_eq!(
        error,
        GroupByError::RowLimitExceeded {
            limit: batch.row_count() - 1,
            actual: batch.row_count(),
        }
    );
}

#[test]
fn empty_global_aggregation_returns_null_sums_and_zero_counts() {
    let batch = Batch::new(vec![Column::Int64(Int64Column::from_values(Vec::new()))]).unwrap();
    let result = execute(
        &batch,
        &[],
        &[AggregateSpec::count_rows(), AggregateSpec::sum(0)],
        GroupByOptions::default(),
    )
    .unwrap();
    assert_eq!(result.groups, [Vec::new()]);
    assert_eq!(
        result.aggregates,
        [[
            AggregateValue::CountRows(0),
            AggregateValue::IntegerSum(None)
        ]]
    );
}

#[test]
fn float_keys_and_duplicate_dictionary_entries_have_canonical_identity() {
    let float_batch = Batch::new(vec![Column::Float64(Float64Column::from_values(vec![
        -0.0,
        0.0,
        f64::from_bits(0x7ff0_0000_0000_0001),
        f64::NAN,
    ]))])
    .unwrap();
    let specs = [AggregateSpec::count_rows()];
    let reference =
        scalar_reference(&float_batch, &[0], &specs, GroupByOptions::default()).unwrap();
    let hash = execute(&float_batch, &[0], &specs, GroupByOptions::default()).unwrap();
    let sorted = execute(
        &float_batch,
        &[0],
        &specs,
        GroupByOptions {
            strategy: GroupByStrategy::Sort,
            ..GroupByOptions::default()
        },
    )
    .unwrap();
    assert_eq!(hash.groups, reference.groups);
    assert_eq!(sorted.groups, reference.groups);
    assert_eq!(hash.aggregates, reference.aggregates);
    assert_eq!(sorted.aggregates, reference.aggregates);
    assert_eq!(hash.serialized_keys, sorted.serialized_keys);
    assert_eq!(hash.stats.groups, 2);
    assert_eq!(hash.aggregates[0], [AggregateValue::CountRows(2)]);
    assert_eq!(hash.aggregates[1], [AggregateValue::CountRows(2)]);

    let duplicate_dictionary = DictionaryColumn::new(
        vec!["same".to_owned(), "same".to_owned()],
        vec![0, 1],
        Validity::all_valid(2),
    )
    .unwrap();
    let dictionary_batch = Batch::new(vec![Column::Utf8(duplicate_dictionary)]).unwrap();
    let result = execute(
        &dictionary_batch,
        &[],
        &[AggregateSpec::distinct_count(0)],
        GroupByOptions::default(),
    )
    .unwrap();
    assert_eq!(result.aggregates, [[AggregateValue::DistinctCount(1)]]);
}
