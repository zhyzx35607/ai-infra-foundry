use tensor_layout_analyzer::{
    checked_numel, checked_shape, DType, LayoutError, MemoryFormat, TensorLayout,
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
