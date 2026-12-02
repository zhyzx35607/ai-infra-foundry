use activation_quant_calibration::{analyze, Tensor};

#[test]
fn constants_have_finite_metrics_and_outlier_saturates_under_clipping() {
    let constant = Tensor {
        name: None,
        shape: vec![1, 4],
        values: vec![3.0; 4],
    };
    let outlier = Tensor {
        name: Some("outlier".into()),
        shape: vec![1, 5],
        values: vec![-1.0, 0.0, 1.0, 1.0, 100.0],
    };
    let report = analyze(vec![constant, outlier], 8, 1, 60.0, 32, 100).unwrap();
    assert!(report.tensors[0].per_tensor[0].symmetric.scale.is_finite());
    let clipped = &report.tensors[1].per_tensor[1].asymmetric;
    assert_eq!(clipped.saturation_count, 2);
    assert!(clipped.mae > 0.0);
    assert_eq!(report.tensors[1].per_channel.len(), 15);
}

#[test]
fn malformed_shapes_and_non_finite_values_are_rejected() {
    let bad_shape = Tensor {
        name: None,
        shape: vec![2, 2],
        values: vec![0.0],
    };
    assert!(analyze(vec![bad_shape], 8, 0, 99.9, 32, 100).is_err());
    let bad_value = Tensor {
        name: None,
        shape: vec![1],
        values: vec![f64::NAN],
    };
    assert!(analyze(vec![bad_value], 8, 0, 99.9, 32, 100).is_err());
}
