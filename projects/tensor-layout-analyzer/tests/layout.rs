use tensor_layout_analyzer::{
    checked_numel, checked_shape, AccessPattern, DType, LayoutError, MemoryFormat, TensorLayout,
};

#[test]
fn checked_arithmetic_and_storage_extent() {
    assert_eq!(checked_shape(&[2, 3]).unwrap(), vec![2, 3]);
    assert!(matches!(
        checked_shape(&[2, -1]),
        Err(LayoutError::NegativeDimension { axis: 1 })
    ));
    assert!(matches!(
        checked_numel(&[u64::MAX, 2]),
        Err(LayoutError::Overflow(_))
    ));
    let t = TensorLayout::explicit(vec![2, 3], vec![8, 2], DType::F32).unwrap();
    assert_eq!(t.byte_size().unwrap(), 24);
    assert_eq!(t.storage_bytes().unwrap(), 52);
}

#[test]
fn predicts_views_and_required_reshape_copy() {
    let row = TensorLayout::row_major(vec![2, 3], DType::F32).unwrap();
    assert!(row.is_contiguous(MemoryFormat::RowMajor));
    assert!(!row.reshape(vec![3, 2]).unwrap().requires_copy);
    let transposed = row.permute(&[1, 0]).unwrap();
    assert!(!transposed.requires_copy);
    assert!(transposed.layout.reshape(vec![6]).unwrap().requires_copy);
    assert_eq!(row.slice(1, 0, 2, 2).unwrap().layout.strides, vec![3, 2]);
}

#[test]
fn empty_and_batched_layouts_are_well_defined() {
    let empty = TensorLayout::row_major(vec![0, 3], DType::F16).unwrap();
    assert_eq!(empty.numel().unwrap(), 0);
    let row = TensorLayout::row_major(vec![4, 3], DType::I32).unwrap();
    assert_eq!(row.split_batch(2).unwrap().layout.shape, vec![2, 3]);
    assert_eq!(row.broadcast_batch(5).unwrap().layout.strides[0], 0);
}

#[test]
fn views_validate_storage_and_overlap_matches_addresses() {
    let valid = TensorLayout::view(vec![2, 2], vec![3, 1], 1, 6, DType::F32).unwrap();
    assert_eq!(valid.required_storage_elements().unwrap(), 6);
    assert!(valid.is_non_overlapping().unwrap());
    assert!(TensorLayout::view(vec![3, 2], vec![3, 1], 1, 6, DType::F32).is_err());
    let broadcast = TensorLayout::explicit(vec![3, 2], vec![0, 1], DType::F32).unwrap();
    assert!(!broadcast.is_non_overlapping().unwrap());
    // Brute-force address uniqueness for a small range of 2-D layouts.
    for rows in 1..=4 {
        for cols in 1..=4 {
            for row_stride in 0..=5 {
                for col_stride in 0..=5 {
                    let layout = TensorLayout::explicit(
                        vec![rows, cols],
                        vec![row_stride, col_stride],
                        DType::U8,
                    )
                    .unwrap();
                    let mut addresses = std::collections::BTreeSet::new();
                    for row in 0..rows {
                        for col in 0..cols {
                            addresses.insert(row * row_stride + col * col_stride);
                        }
                    }
                    assert_eq!(
                        layout.is_non_overlapping().unwrap(),
                        addresses.len() == (rows * cols) as usize,
                        "shape={rows}x{cols}, strides={row_stride},{col_stride}"
                    );
                    assert_eq!(
                        layout.required_storage_elements().unwrap(),
                        addresses.iter().max().copied().unwrap() + 1
                    );
                }
            }
        }
    }
}

#[test]
fn tiled_estimate_counts_cache_and_transaction_units() {
    let layout = TensorLayout::row_major(vec![4, 8], DType::F32).unwrap();
    let estimate = layout
        .estimate_access(
            &[0, 0],
            &AccessPattern {
                tile_shape: vec![2, 4],
                memory_transaction_bytes: 16,
                cache_line_bytes: 64,
                copy_if_non_contiguous: true,
            },
        )
        .unwrap();
    assert_eq!(estimate.logical_elements, 8);
    assert_eq!(estimate.unique_transactions, 2);
    assert_eq!(estimate.cache_lines, 1);
    assert_eq!(estimate.temporary_copy_bytes, 0);
}
