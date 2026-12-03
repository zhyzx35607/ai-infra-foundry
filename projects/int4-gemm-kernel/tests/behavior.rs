use int4_gemm_kernel::diagnostics::{compare, ErrorStatsError};
use int4_gemm_kernel::gemm::{matmul, matmul_scalar};
use int4_gemm_kernel::pack::{PackedWeights, QuantizationKind};
use int4_gemm_kernel::reference;
use int4_gemm_kernel::Error;

#[test]
fn odd_shape_round_trip_handles_k_and_nibble_tails() {
    let source = vec![
        -2.0, 0.5, 3.0, 1.0, 4.0, -1.0, 2.0, 5.0, 0.0, -3.0, 1.5, 7.0, 6.0, -2.0, 2.5,
    ];
    for kind in [QuantizationKind::Signed, QuantizationKind::Unsigned] {
        let packed = PackedWeights::pack(&source, 5, 3, 2, kind).unwrap();
        let decoded = packed.unpack().unwrap();
        assert_eq!(decoded.len(), source.len());
        assert_eq!(packed.packed_nibbles().len(), source.len().div_ceil(2));
        assert_eq!(packed.packed_nibbles().last().unwrap() & 0xf0, 0);
        assert!(decoded.iter().all(|value| value.is_finite()));
        assert_eq!(packed.scales().len(), 3 * 3);
    }
}

#[test]
fn per_group_unsigned_zero_points_are_asymmetric_and_zero_groups_are_stable() {
    let packed =
        PackedWeights::pack(&[1.0, 2.0, -4.0, 8.0], 4, 1, 2, QuantizationKind::Unsigned).unwrap();
    assert_eq!(packed.zero_points(), &[0, 5]);
    let all_zero = PackedWeights::pack(&[0.0; 4], 4, 1, 2, QuantizationKind::Unsigned).unwrap();
    assert_eq!(all_zero.zero_points(), &[0, 0]);
    assert_eq!(all_zero.scales(), &[1.0, 1.0]);
    assert_eq!(all_zero.unpack().unwrap(), [0.0; 4]);
}

#[test]
fn zero_asymmetric_and_saturation_fixtures_produce_expected_gemm_outputs() {
    let asymmetric_source = [1.0, 2.0, -4.0, 8.0];
    let asymmetric =
        PackedWeights::pack(&asymmetric_source, 4, 1, 2, QuantizationKind::Unsigned).unwrap();
    let activation = [1.0; 4];
    let actual = matmul(&activation, &asymmetric, 1, 4, 1).unwrap();
    let expected = reference::matmul(&activation, &asymmetric_source, 1, 4, 1).unwrap();
    assert!((actual[0] - expected[0]).abs() < 0.1);

    let zero_weights = PackedWeights::pack(&[0.0; 6], 3, 2, 2, QuantizationKind::Signed).unwrap();
    assert_eq!(
        matmul(&[2.0, -1.0, 4.0], &zero_weights, 1, 3, 2).unwrap(),
        [0.0, 0.0]
    );

    let endpoints = PackedWeights::pack(&[-8.0, 7.0], 2, 1, 2, QuantizationKind::Signed).unwrap();
    assert_eq!(matmul(&[1.0, 1.0], &endpoints, 1, 2, 1).unwrap(), [-1.0]);
}

#[test]
fn signed_and_unsigned_endpoint_nibbles_round_trip() {
    let signed = PackedWeights::pack(&[-8.0, 7.0], 2, 1, 2, QuantizationKind::Signed).unwrap();
    let unsigned = PackedWeights::pack(&[0.0, 15.0], 2, 1, 2, QuantizationKind::Unsigned).unwrap();
    assert_eq!(signed.packed_nibbles(), &[0x78]);
    assert_eq!(unsigned.packed_nibbles(), &[0xf0]);
    assert_eq!(signed.unpack().unwrap(), [-8.0, 7.0]);
    assert_eq!(unsigned.unpack().unwrap(), [0.0, 15.0]);
}

#[test]
fn packed_data_checks_nibble_padding_and_checked_dimensions() {
    let packed =
        PackedWeights::pack(&[0.0, 1.0, 2.0], 3, 1, 2, QuantizationKind::Unsigned).unwrap();
    let mut nibbles = packed.packed_nibbles().to_vec();
    *nibbles.last_mut().unwrap() |= 0xf0;
    assert_eq!(
        PackedWeights::from_packed_parts(
            3,
            1,
            2,
            QuantizationKind::Unsigned,
            nibbles,
            packed.scales().to_vec(),
            packed.zero_points().to_vec(),
        ),
        Err(Error::InvalidPadding)
    );
    assert_eq!(
        PackedWeights::pack(&[], usize::MAX, 2, 1, QuantizationKind::Signed),
        Err(Error::DimensionOverflow)
    );
    assert!(
        PackedWeights::pack(&[1.0, 2.0, 3.0], 3, 1, usize::MAX, QuantizationKind::Signed).is_ok()
    );
}

#[test]
fn tiled_and_scalar_kernels_match_reference_on_odd_random_shape() {
    let (m, k, n) = (3, 129, 5);
    let input: Vec<f32> = (0..m * k)
        .map(|index| ((index * 17 % 101) as f32 - 50.0) / 17.0)
        .collect();
    let weights: Vec<f32> = (0..k * n)
        .map(|index| ((index * 29 % 79) as f32 - 39.0) / 13.0)
        .collect();
    let packed = PackedWeights::pack(&weights, k, n, 31, QuantizationKind::Signed).unwrap();
    let tiled = matmul(&input, &packed, m, k, n).unwrap();
    let scalar = matmul_scalar(&input, &packed, m, k, n).unwrap();
    let dequantized_reference =
        reference::matmul(&input, &packed.unpack().unwrap(), m, k, n).unwrap();
    let original_reference = reference::matmul(&input, &weights, m, k, n).unwrap();

    for ((tiled_value, scalar_value), decoded_value) in
        tiled.iter().zip(&scalar).zip(&dequantized_reference)
    {
        assert!((tiled_value - scalar_value).abs() < 2.0e-4);
        assert!((tiled_value - decoded_value).abs() < 2.0e-3);
    }
    let stats = compare(&tiled, &original_reference).unwrap();
    assert!(stats.max_abs >= stats.mean_abs);
    assert!(stats.p50_abs <= stats.p90_abs && stats.p90_abs <= stats.p99_abs);
}

#[test]
fn invalid_shapes_and_diagnostic_inputs_are_rejected() {
    assert!(PackedWeights::pack(&[0.0], 1, 1, 0, QuantizationKind::Signed).is_err());
    assert!(PackedWeights::pack(&[f32::NAN], 1, 1, 1, QuantizationKind::Signed).is_err());
    let packed = PackedWeights::pack(&[1.0, 2.0], 2, 1, 1, QuantizationKind::Unsigned).unwrap();
    assert!(matmul(&[1.0], &packed, 1, 2, 1).is_err());
    assert!(matches!(
        matmul(&[1.0, 2.0, 3.0], &packed, 1, 3, 2),
        Err(Error::MatrixShapeMismatch { .. })
    ));
    assert_eq!(compare(&[], &[]), Err(ErrorStatsError::EmptyInput));
    assert!(matches!(
        compare(&[1.0], &[1.0, 2.0]),
        Err(ErrorStatsError::LengthMismatch { .. })
    ));
}
