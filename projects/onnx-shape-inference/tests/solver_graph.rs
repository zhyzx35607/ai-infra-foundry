use onnx_shape_inference::diagnostic::DiagnosticCode;
use onnx_shape_inference::infer_graph;
use onnx_shape_inference::ir::{DType, Dim, Graph, Node, TensorType, ValueInfo};
use onnx_shape_inference::solver::{Constraint, ConstraintKind, ConstraintSolver, Provenance};
use std::collections::BTreeMap;

fn source(rule: &str) -> Provenance {
    Provenance::new(Some("reshape_0".into()), Some("Reshape".into()), rule)
}

#[test]
fn equality_solver_propagates_symbols_and_reports_both_conflict_sources() {
    let mut solver = ConstraintSolver::default();
    solver.add(Constraint::new(
        ConstraintKind::Equal {
            left: Dim::Symbol("batch".into()),
            right: Dim::Symbol("n".into()),
        },
        source("batch matches n"),
    ));
    solver.add(Constraint::new(
        ConstraintKind::Equal {
            left: Dim::Symbol("batch".into()),
            right: Dim::Known(8),
        },
        source("batch is fixed by shape"),
    ));
    solver.add(Constraint::new(
        ConstraintKind::Equal {
            left: Dim::Symbol("n".into()),
            right: Dim::Known(16),
        },
        source("second declaration"),
    ));

    let result = solver.solve();
    assert_eq!(result.substitutions["batch"], Dim::Known(8));
    assert_eq!(result.substitutions["n"], Dim::Known(8));
    assert_eq!(result.diagnostics.len(), 1);
    assert!(result.diagnostics[0]
        .message
        .contains("batch is fixed by shape"));
    assert!(result.diagnostics[0].message.contains("second declaration"));
    assert!(result.unresolved.is_empty());
}

#[test]
fn solver_keeps_symbolic_broadcast_and_divisibility_conditional() {
    let mut solver = ConstraintSolver::default();
    solver.add(Constraint::new(
        ConstraintKind::Broadcastable {
            left: Dim::Symbol("batch".into()),
            right: Dim::Known(4),
        },
        source("broadcast leading axis"),
    ));
    solver.add(Constraint::new(
        ConstraintKind::Divisible {
            value: Dim::Symbol("hidden".into()),
            divisor: 8,
        },
        source("split attention heads"),
    ));
    let result = solver.solve();
    assert!(result.diagnostics.is_empty());
    assert_eq!(result.unresolved.len(), 2);

    solver.add(Constraint::new(
        ConstraintKind::Divisible {
            value: Dim::Known(10),
            divisor: 4,
        },
        source("known invalid split"),
    ));
    let result = solver.solve();
    assert!(result
        .diagnostics
        .iter()
        .any(|d| d.code == DiagnosticCode::ConstraintConflict));
}

#[test]
fn graph_validation_reports_cycle_path_and_rejects_unsupported_ir() {
    let tensor = TensorType {
        dtype: DType::F32,
        shape: Some(vec![Dim::Known(2)]),
        layout: None,
    };
    let graph = Graph {
        ir_version: 1,
        name: "cycle".into(),
        inputs: vec![ValueInfo {
            name: "x".into(),
            tensor,
        }],
        outputs: vec!["b".into()],
        nodes: vec![
            Node {
                name: "first".into(),
                op: "Transpose".into(),
                inputs: vec!["b".into()],
                outputs: vec!["a".into()],
                attributes: BTreeMap::new(),
            },
            Node {
                name: "second".into(),
                op: "Transpose".into(),
                inputs: vec!["a".into()],
                outputs: vec!["b".into()],
                attributes: BTreeMap::new(),
            },
        ],
        initializers: BTreeMap::new(),
        value_info: BTreeMap::new(),
    };
    let report = infer_graph(&graph);
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.message.contains("first -> second -> first")));

    let mut invalid_version = graph;
    invalid_version.ir_version = 99;
    let report = infer_graph(&invalid_version);
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.message.contains("unsupported graph IR version")));
}

#[test]
fn graph_inference_uses_stable_topology_and_checks_declared_value_info() {
    let tensor = TensorType {
        dtype: DType::F32,
        shape: Some(vec![Dim::Known(2), Dim::Known(3)]),
        layout: None,
    };
    let transpose = |name: &str, input: &str, output: &str| Node {
        name: name.into(),
        op: "transpose".into(),
        inputs: vec![input.into()],
        outputs: vec![output.into()],
        attributes: BTreeMap::from([("perm".into(), serde_json::json!([1, 0]))]),
    };
    let graph = Graph {
        ir_version: 1,
        name: "topology".into(),
        inputs: vec![ValueInfo {
            name: "x".into(),
            tensor,
        }],
        outputs: vec!["z".into()],
        nodes: vec![transpose("second", "y", "z"), transpose("first", "x", "y")],
        initializers: BTreeMap::new(),
        value_info: BTreeMap::new(),
    };
    let report = infer_graph(&graph);
    assert!(report.diagnostics.is_empty());
    assert_eq!(report.node_order, vec!["first", "second"]);
    assert_eq!(report.graph.nodes[0].name, "first");
    assert_eq!(
        report.graph.value_info["z"].shape,
        Some(vec![Dim::Known(2), Dim::Known(3)])
    );

    let mut declared = graph;
    declared.value_info.insert(
        "y".into(),
        TensorType {
            dtype: DType::F32,
            shape: Some(vec![Dim::Known(3), Dim::Known(4)]),
            layout: None,
        },
    );
    let report = infer_graph(&declared);
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == DiagnosticCode::ConstraintConflict));
}
