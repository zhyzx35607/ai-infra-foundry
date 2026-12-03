use ggml_block_matvec::{
    dequantize_matrix, matvec_dequantized_reference, matvec_fused, MatvecError, QuantFormat,
    BLOCK_LEN,
};

fn block_with_scale(format: QuantFormat, scale_bits: u16, values: &[u8]) -> Vec<u8> {
    let mut block = Vec::with_capacity(format.block_bytes());
    block.extend_from_slice(&scale_bits.to_le_bytes());
    block.extend_from_slice(values);
    block
}

#[test]
fn decodes_specification_layouts_and_little_endian_scales() {
    // Q4_0 byte 0xa7 means lane 0 = 7 - 8 and lane 16 = 10 - 8.
    let q4 = block_with_scale(QuantFormat::Q4_0, 0x3e00, &[0xa7; 16]);
    let decoded_q4 = dequantize_matrix(QuantFormat::Q4_0, &q4, 1, BLOCK_LEN).unwrap();
    assert_eq!(&decoded_q4[..16], &[-1.5; 16]);
    assert_eq!(&decoded_q4[16..], &[3.0; 16]);

    // Q8_0 scale is binary16 0.5; bytes are signed two's-complement integers.
    let mut q8_values = vec![0u8; 32];
    q8_values[0] = (-2i8) as u8;
    q8_values[31] = 6;
    let q8 = block_with_scale(QuantFormat::Q8_0, 0x3800, &q8_values);
    let decoded_q8 = dequantize_matrix(QuantFormat::Q8_0, &q8, 1, BLOCK_LEN).unwrap();
    assert_eq!(decoded_q8[0], -1.0);
    assert_eq!(decoded_q8[31], 3.0);
    assert!(decoded_q8[1..31].iter().all(|value| *value == 0.0));
}

#[test]
fn fused_parallel_rows_match_independent_decoded_reference() {
    let rows = 5;
    let cols = 64;
    let vector: Vec<f32> = (0..cols)
        .map(|index| (index as f32 - 19.0) / 13.0)
        .collect();
    for format in [QuantFormat::Q4_0, QuantFormat::Q8_0] {
        let mut weights = Vec::new();
        for block_index in 0..(rows * cols / BLOCK_LEN) {
            let mut block = vec![0u8; format.block_bytes()];
            block[..2].copy_from_slice(&0x3c00u16.to_le_bytes());
            match format {
                QuantFormat::Q4_0 => {
                    for (index, byte) in block[2..].iter_mut().enumerate() {
                        *byte = ((index + block_index) as u8 & 0x0f)
                            | (((index * 3 + block_index) as u8 & 0x0f) << 4);
                    }
                }
                QuantFormat::Q8_0 => {
                    for (index, byte) in block[2..].iter_mut().enumerate() {
                        *byte = ((index as i32 * 17 + block_index as i32 * 11) as i8) as u8;
                    }
                }
            }
            weights.extend_from_slice(&block);
        }

        let reference =
            matvec_dequantized_reference(format, &weights, &vector, rows, cols).unwrap();
        let serial = matvec_fused(format, &weights, &vector, rows, cols, 1).unwrap();
        let parallel = matvec_fused(format, &weights, &vector, rows, cols, 4).unwrap();
        assert_eq!(serial, reference);
        assert_eq!(parallel, reference);
    }
}

#[test]
fn rejects_truncation_invalid_shapes_nonfinite_values_and_unknown_formats() {
    let valid_block = block_with_scale(QuantFormat::Q4_0, 0x3c00, &[0x88; 16]);
    assert!(matches!(
        dequantize_matrix(
            QuantFormat::Q4_0,
            &valid_block[..valid_block.len() - 1],
            1,
            32
        ),
        Err(MatvecError::InvalidWeightsLength { .. })
    ));
    assert!(matches!(
        dequantize_matrix(QuantFormat::Q4_0, &valid_block, 1, 31),
        Err(MatvecError::InvalidShape { .. })
    ));
    assert!(matches!(
        dequantize_matrix(QuantFormat::Q4_0, &[], usize::MAX, 32),
        Err(MatvecError::ShapeTooLarge { .. })
    ));
    assert!(matches!(
        matvec_fused(QuantFormat::Q4_0, &valid_block, &[0.0; 32], 1, 32, 0),
        Err(MatvecError::InvalidWorkerCount { .. })
    ));
    assert!(matches!(
        matvec_fused(QuantFormat::Q4_0, &valid_block, &[f32::NAN; 32], 1, 32, 1),
        Err(MatvecError::NonFiniteVectorValue { index: 0 })
    ));
    assert!(matches!(
        QuantFormat::from_ggml_type_id(6),
        Err(MatvecError::UnsupportedFormatId(6))
    ));
    assert!(matches!(
        QuantFormat::from_name("Q5_0"),
        Err(MatvecError::UnsupportedFormatName(_))
    ));
}
