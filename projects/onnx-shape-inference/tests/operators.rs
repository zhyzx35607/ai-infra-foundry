use onnx_shape_inference::diagnostic::DiagnosticCode;
use onnx_shape_inference::ir::{
    DType, Dim, DimExpr, Layout, Node, OperatorInput, TensorConstant, TensorType,
};
use onnx_shape_inference::operators::infer_operator;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn tensor(shape: Vec<Dim>, dtype: DType) -> OperatorInput {
    OperatorInput {
        tensor: TensorType {
            dtype,
            shape: Some(shape),
            layout: None,
        },
        constant: None,
    }
}

fn run(
    op: &str,
    inputs: Vec<OperatorInput>,
    attrs: Value,
) -> Result<Vec<OperatorInput>, onnx_shape_inference::diagnostic::Diagnostic> {
    let node = Node {
        name: format!("test_{op}"),
        op: op.to_owned(),
        inputs: (0..inputs.len()).map(|i| format!("x{i}")).collect(),
        outputs: vec!["y".into()],
        attributes: attrs
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
    };
    infer_operator(&node, &inputs).map(|result| {
        result
            .outputs
            .into_iter()
            .map(|tensor| OperatorInput {
                tensor,
                constant: None,
            })
            .collect()
    })
}

#[test]
fn reshape_broadcast_and_matmul_preserve_symbolic_conditions() {
    let reshaped = run(
        "reshape",
        vec![tensor(
            vec![Dim::Known(2), Dim::Known(3), Dim::Known(4)],
            DType::F32,
        )],
        json!({"shape":[0,-1]}),
    )
    .unwrap();
    assert_eq!(
        reshaped[0].tensor.shape,
        Some(vec![Dim::Known(2), Dim::Known(12)])
    );

    let result = infer_operator(
        &Node {
            name: "broadcast".into(),
            op: "add".into(),
            inputs: vec!["a".into(), "b".into()],
            outputs: vec!["c".into()],
            attributes: BTreeMap::new(),
        },
        &[
            tensor(vec![Dim::Unknown], DType::F32),
            tensor(vec![Dim::Unknown], DType::F32),
        ],
    )
    .unwrap();
    assert!(matches!(
        result.outputs[0].shape.as_ref().unwrap()[0],
        Dim::Expr(DimExpr::Broadcast { .. })
    ));
    assert_eq!(result.constraints.len(), 1);

    let result = infer_operator(
        &Node {
            name: "matmul".into(),
            op: "matmul".into(),
            inputs: vec!["a".into(), "b".into()],
            outputs: vec!["c".into()],
            attributes: BTreeMap::new(),
        },
        &[
            tensor(
                vec![Dim::Symbol("batch".into()), Dim::Known(5), Dim::Known(4)],
                DType::F32,
            ),
            tensor(
                vec![Dim::Symbol("batch".into()), Dim::Known(4), Dim::Known(7)],
                DType::F32,
            ),
        ],
    )
    .unwrap();
    assert_eq!(
        result.outputs[0].shape,
        Some(vec![
            Dim::Symbol("batch".into()),
            Dim::Known(5),
            Dim::Known(7)
        ])
    );
    assert!(result.constraints.is_empty());
}

#[test]
fn convolution_and_concatenate_use_checked_arithmetic_and_expression_dims() {
    let conv = infer_operator(
        &Node {
            name: "conv".into(),
            op: "conv".into(),
            inputs: vec!["x".into(), "w".into()],
            outputs: vec!["y".into()],
            attributes: json!({"strides":[2,2],"pads":[1,1,1,1]})
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        },
        &[
            tensor(
                vec![Dim::Known(1), Dim::Known(3), Dim::Known(32), Dim::Known(32)],
                DType::F32,
            ),
            tensor(
                vec![Dim::Known(8), Dim::Known(3), Dim::Known(3), Dim::Known(3)],
                DType::F32,
            ),
        ],
    )
    .unwrap();
    assert_eq!(
        conv.outputs[0].shape,
        Some(vec![
            Dim::Known(1),
            Dim::Known(8),
            Dim::Known(16),
            Dim::Known(16)
        ])
    );

    let dynamic_conv = infer_operator(
        &Node {
            name: "same_conv".into(),
            op: "conv".into(),
            inputs: vec!["x".into(), "w".into()],
            outputs: vec!["y".into()],
            attributes: json!({"strides":[2,2],"auto_pad":"SAME_UPPER"})
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        },
        &[
            tensor(
                vec![
                    Dim::Symbol("N".into()),
                    Dim::Known(3),
                    Dim::Symbol("H".into()),
                    Dim::Symbol("W".into()),
                ],
                DType::F32,
            ),
            tensor(
                vec![Dim::Known(8), Dim::Known(3), Dim::Known(3), Dim::Known(3)],
                DType::F32,
            ),
        ],
    )
    .unwrap();
    assert!(matches!(
        dynamic_conv.outputs[0].shape.as_ref().unwrap()[2],
        Dim::Expr(DimExpr::CeilDiv { .. })
    ));

    let concat = infer_operator(
        &Node {
            name: "concat".into(),
            op: "concat".into(),
            inputs: vec!["a".into(), "b".into()],
            outputs: vec!["c".into()],
            attributes: json!({"axis":1})
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        },
        &[
            tensor(vec![Dim::Known(2), Dim::Symbol("left".into())], DType::F32),
            tensor(vec![Dim::Known(2), Dim::Symbol("right".into())], DType::F32),
        ],
    )
    .unwrap();
    assert!(matches!(
        concat.outputs[0].shape.as_ref().unwrap()[1],
        Dim::Expr(DimExpr::Sum { .. })
    ));
}

#[test]
fn slice_gather_transpose_and_reduce_handle_axes_and_layout() {
    let slice = run(
        "slice",
        vec![tensor(vec![Dim::Known(10), Dim::Known(20)], DType::F32)],
        json!({"starts":[-8,2],"ends":[10,20],"axes":[0,1],"steps":[2,3]}),
    )
    .unwrap();
    assert_eq!(
        slice[0].tensor.shape,
        Some(vec![Dim::Known(4), Dim::Known(6)])
    );

    let gather_inputs = vec![
        tensor(
            vec![Dim::Known(2), Dim::Known(3), Dim::Known(4)],
            DType::F32,
        ),
        tensor(vec![Dim::Known(5), Dim::Known(6)], DType::I64),
    ];
    let gather = infer_operator(
        &Node {
            name: "gather".into(),
            op: "gather".into(),
            inputs: vec!["data".into(), "indices".into()],
            outputs: vec!["y".into()],
            attributes: json!({"axis":1})
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        },
        &gather_inputs,
    )
    .unwrap();
    assert_eq!(
        gather.outputs[0].shape,
        Some(vec![
            Dim::Known(2),
            Dim::Known(5),
            Dim::Known(6),
            Dim::Known(4)
        ])
    );

    let mut input = tensor(
        vec![Dim::Known(1), Dim::Known(2), Dim::Known(3)],
        DType::F32,
    );
    input.tensor.layout = Some(Layout {
        name: "NCHW".into(),
        axis_order: vec!["N".into(), "C".into(), "W".into()],
    });
    let transposed = infer_operator(
        &Node {
            name: "transpose".into(),
            op: "transpose".into(),
            inputs: vec!["x".into()],
            outputs: vec!["y".into()],
            attributes: json!({"perm":[0,2,1]})
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        },
        &[input],
    )
    .unwrap();
    assert_eq!(
        transposed.outputs[0].layout.as_ref().unwrap().axis_order,
        vec!["N", "W", "C"]
    );

    let reduced = run(
        "reduce",
        vec![tensor(
            vec![Dim::Known(2), Dim::Known(3), Dim::Known(4)],
            DType::F32,
        )],
        json!({"axes":[-1,1],"keepdims":false}),
    )
    .unwrap();
    assert_eq!(reduced[0].tensor.shape, Some(vec![Dim::Known(2)]));
}

#[test]
fn incompatible_shapes_and_types_are_diagnosed() {
    let result = infer_operator(
        &Node {
            name: "matmul_bad".into(),
            op: "matmul".into(),
            inputs: vec!["a".into(), "b".into()],
            outputs: vec!["c".into()],
            attributes: BTreeMap::new(),
        },
        &[
            tensor(vec![Dim::Known(3), Dim::Known(4)], DType::F32),
            tensor(vec![Dim::Known(5), Dim::Known(6)], DType::F32),
        ],
    );
    assert_eq!(result.unwrap_err().code, DiagnosticCode::ShapeMismatch);

    let result = infer_operator(
        &Node {
            name: "add_bad".into(),
            op: "add".into(),
            inputs: vec!["a".into(), "b".into()],
            outputs: vec!["c".into()],
            attributes: BTreeMap::new(),
        },
        &[
            tensor(vec![Dim::Known(2)], DType::F32),
            tensor(vec![Dim::Known(2)], DType::I32),
        ],
    );
    assert_eq!(result.unwrap_err().code, DiagnosticCode::TypeMismatch);
}

#[test]
fn reshape_constant_input_is_consumed_as_shape_data() {
    let mut shape = tensor(vec![Dim::Known(2)], DType::I64);
    shape.constant = Some(TensorConstant {
        dtype: DType::I64,
        shape: vec![2],
        values: vec![json!(3), json!(2)],
    });
    let outputs = run(
        "reshape",
        vec![
            tensor(vec![Dim::Known(2), Dim::Known(3)], DType::F32),
            shape,
        ],
        json!({}),
    )
    .unwrap();
    assert_eq!(
        outputs[0].tensor.shape,
        Some(vec![Dim::Known(3), Dim::Known(2)])
    );
}
