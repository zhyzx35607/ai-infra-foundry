use onnx_sparse_fusion_analyzer::Model;

#[test]
fn estimates_storage_and_classifies_shape_and_quantization_boundaries() {
    let source = include_str!("../fixtures/model.json");
    let model: Model = serde_json::from_str(source).unwrap();
    let report = model.analyze().unwrap();
    assert_eq!(report.totals.dense_initializer_bytes, 72);
    assert_eq!(report.totals.encoded_initializer_bytes, 60);
    assert_eq!(report.totals.initializer_savings_bytes, 12);
    assert_eq!(report.tensors[1].nonzero_density, 1.0);
    let fusion = |producer: &str| report.fusions.iter().find(|f| f.producer == producer).unwrap();
    assert_eq!(fusion("relu1").classification, "safe");
    assert_eq!(fusion("relu1").intermediate_bytes, 64);
    assert_eq!(fusion("relu2").classification, "unsupported");
    assert!(fusion("relu2").reasons.iter().any(|r| r.contains("quantization")));
    assert_eq!(fusion("matmul").classification, "conditional");
    assert_eq!(report.totals.conditional_intermediate_bytes, 64);
}

#[test]
fn unknown_encodings_bad_density_and_invalid_scales_fail_closed() {
    let source = include_str!("../fixtures/model.json");
    let model: Model = serde_json::from_str(&source.replace("\"csr\"", "\"block_magic\"" )).unwrap();
    assert!(model.analyze().unwrap_err().contains("unsupported initializer encoding"));
    let model: Model = serde_json::from_str(&source.replace("\"nnz\":4,\"index_bytes\":4", "\"nnz\":17,\"index_bytes\":4")).unwrap();
    assert!(model.analyze().unwrap_err().contains("nnz exceeds"));
    let model: Model = serde_json::from_str(&source.replace("0.25", "0.0")).unwrap();
    assert!(model.analyze().unwrap_err().contains("quantization scale"));
}
