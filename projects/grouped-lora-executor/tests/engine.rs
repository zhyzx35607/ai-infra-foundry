use grouped_lora_executor::{
    dense_oracle, execute_into, AdapterBank, LoraAdapter, MatrixView2, Scratch, SelectionBatch,
    WeightedAdapter,
};

fn view(rows: usize, cols: usize, data: &[f32]) -> MatrixView2<'_> {
    MatrixView2::new(rows, cols, data).expect("valid test tensor")
}

fn small_case() -> (Vec<f32>, Vec<f32>, AdapterBank<'static>, SelectionBatch) {
    let base_data = vec![1.0, 0.0, 0.0, 1.0];
    let a0: &'static [f32] = &[1.0, 0.0];
    let b0: &'static [f32] = &[1.0, 2.0];
    let a1: &'static [f32] = &[0.0, 1.0];
    let b1: &'static [f32] = &[3.0, 4.0];
    let bank = AdapterBank::new(
        2,
        2,
        vec![
            LoraAdapter::new(view(2, 1, a0), view(1, 2, b0), 1.0).unwrap(),
            LoraAdapter::new(view(2, 1, a1), view(1, 2, b1), 2.0).unwrap(),
        ],
    )
    .unwrap();
    let selections = SelectionBatch::new(vec![
        vec![WeightedAdapter {
            index: 0,
            weight: 1.0,
        }],
        vec![WeightedAdapter {
            index: 1,
            weight: 1.0,
        }],
        vec![
            WeightedAdapter {
                index: 0,
                weight: 0.5,
            },
            WeightedAdapter {
                index: 1,
                weight: 0.25,
            },
        ],
    ])
    .unwrap();
    (
        base_data,
        vec![1.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        bank,
        selections,
    )
}

#[test]
fn mixed_rows_and_mixtures_match_dense_oracle_and_scatter_in_input_order() {
    let (base_data, input_data, bank, selections) = small_case();
    let input = view(3, 2, &input_data);
    let base = view(2, 2, &base_data);
    let mut output = vec![0.0; 6];
    let mut scratch = Scratch::new(1024);

    let stats = execute_into(input, base, &bank, &selections, &mut scratch, &mut output).unwrap();
    let oracle = dense_oracle(input, base, &bank, &selections, 1024).unwrap();

    assert_eq!(output, vec![2.0, 2.0, 6.0, 9.0, 3.0, 4.0]);
    assert_eq!(output, oracle.output);
    assert!(stats.peak_scratch_bytes <= 1024);
}

#[test]
fn rejects_malformed_or_non_finite_inputs_and_unknown_adapter_indices() {
    assert!(MatrixView2::new(2, 2, &[1.0, 2.0, 3.0]).is_err());
    assert!(MatrixView2::new(1, 1, &[f32::INFINITY]).is_err());

    let a = view(2, 1, &[1.0, 0.0]);
    let wrong_rank_b = view(2, 2, &[1.0; 4]);
    assert!(LoraAdapter::new(a, wrong_rank_b, 1.0).is_err());
    assert!(LoraAdapter::new(a, view(1, 2, &[1.0, 1.0]), f32::NAN).is_err());
    assert!(SelectionBatch::new(vec![vec![WeightedAdapter {
        index: 0,
        weight: f32::NAN,
    }]])
    .is_err());

    let (base_data, input_data, bank, _) = small_case();
    let input = view(3, 2, &input_data);
    let base = view(2, 2, &base_data);
    let invalid_selection = SelectionBatch::new(vec![
        vec![WeightedAdapter {
            index: 9,
            weight: 1.0,
        }],
        vec![],
        vec![],
    ])
    .unwrap();
    let mut output = vec![0.0; 6];
    assert!(execute_into(
        input,
        base,
        &bank,
        &invalid_selection,
        &mut Scratch::new(1024),
        &mut output,
    )
    .is_err());
}

#[test]
fn reuses_bounded_low_rank_scratch_without_a_dense_delta() {
    let dim = 64;
    let batch = 8;
    let base_data = vec![0.0; dim * dim];
    let input_data = vec![0.25; batch * dim];
    let a_data = vec![1.0; dim];
    let b_data = vec![0.5; dim];
    let base = view(dim, dim, &base_data);
    let input = view(batch, dim, &input_data);
    let bank = AdapterBank::new(
        dim,
        dim,
        vec![LoraAdapter::new(view(dim, 1, &a_data), view(1, dim, &b_data), 1.0).unwrap()],
    )
    .unwrap();
    let selections = SelectionBatch::new(
        (0..batch)
            .map(|_| {
                vec![WeightedAdapter {
                    index: 0,
                    weight: 1.0,
                }]
            })
            .collect(),
    )
    .unwrap();
    let mut scratch = Scratch::new(512);
    let mut output = vec![0.0; batch * dim];
    let first = execute_into(input, base, &bank, &selections, &mut scratch, &mut output).unwrap();
    let second = execute_into(input, base, &bank, &selections, &mut scratch, &mut output).unwrap();

    let dense_delta_bytes = dim * dim * std::mem::size_of::<f32>();
    assert!(first.peak_scratch_bytes <= 512);
    assert!(second.peak_scratch_bytes <= 512);
    assert!(second.peak_scratch_bytes < dense_delta_bytes);
    assert!(output.iter().all(|value| (*value - 8.0).abs() < 1e-5));
}

#[test]
fn dense_oracle_enforces_its_small_shape_scratch_budget() {
    let (base_data, input_data, bank, selections) = small_case();
    assert!(dense_oracle(
        view(3, 2, &input_data),
        view(2, 2, &base_data),
        &bank,
        &selections,
        15,
    )
    .is_err());
}
