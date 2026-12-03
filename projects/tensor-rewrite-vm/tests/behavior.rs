use std::collections::HashMap;
use tensor_rewrite_vm::verify::{compare_execution, verify_seeded};
use tensor_rewrite_vm::{
    compilation_stats, execute_optimized, execute_reference, optimize, ConstantDef, Graph,
    InputDef, Node, Op, Tensor,
};

#[test]
fn seeded_verifier_covers_operator_equivalence_and_fusion_metrics() {
    let report = verify_seeded(48, 24).expect("seeded graphs should agree");
    assert_eq!(report.graphs_verified, 24);
    assert!(report.rejected_incompatible_shape);
    assert!(
        report.fusion_fixture.optimized_dispatches < report.fusion_fixture.reference_dispatches
    );
    assert!(
        report.fusion_fixture.optimized_intermediate_allocations
            < report.fusion_fixture.reference_intermediate_allocations
    );
}

#[test]
fn optimizer_rewrites_views_and_duplicate_expressions_without_numeric_identities() {
    let graph = Graph {
        inputs: vec![input("x", vec![2])],
        constants: vec![
            constant("zero", vec![2], vec![0.0, 0.0]),
            constant("one", vec![2], vec![1.0, 1.0]),
        ],
        nodes: vec![
            Node {
                id: "view".into(),
                op: Op::Reshape {
                    input: "x".into(),
                    shape: vec![2],
                },
            },
            Node {
                id: "identity_transpose".into(),
                op: Op::Transpose {
                    input: "view".into(),
                    axes: vec![0],
                },
            },
            Node {
                id: "empty_reduction".into(),
                op: Op::ReduceSum {
                    input: "identity_transpose".into(),
                    axes: vec![],
                    keep_dims: false,
                },
            },
            add("twice", "empty_reduction", "empty_reduction"),
            add("duplicate", "empty_reduction", "empty_reduction"),
            add("combined", "duplicate", "twice"),
            add("plus_zero", "x", "zero"),
            Node {
                id: "out".into(),
                op: Op::Mul {
                    lhs: "plus_zero".into(),
                    rhs: "one".into(),
                },
            },
        ],
        outputs: vec!["combined".into(), "out".into()],
    };
    let optimized = optimize(&graph).expect("graph should optimize");
    assert_eq!(optimized.identity_rewrites, 3);
    assert_eq!(optimized.common_subexpressions, 1);
    assert_eq!(optimized.graph.nodes.len(), 4);

    let inputs = HashMap::from([("x".into(), Tensor::new(vec![2], vec![-0.0, 2.0]).unwrap())]);
    let reference = execute_reference(&graph, &inputs).expect("reference execution");
    let actual = execute_optimized(&graph, &inputs).expect("optimized execution");
    assert_eq!(optimized.graph.outputs, graph.outputs);
    assert_eq!(reference.outputs["combined"], actual.outputs["combined"]);
    assert_eq!(reference.outputs["out"], actual.outputs["out"]);
    assert_eq!(actual.outputs["out"].data[0].to_bits(), 0.0f32.to_bits());
}

#[test]
fn liveness_planner_reuses_a_released_intermediate_slot() {
    let graph = Graph {
        inputs: vec![
            input("a", vec![2, 2]),
            input("b", vec![2, 2]),
            input("c", vec![2, 2]),
            input("d", vec![2, 2]),
        ],
        constants: Vec::new(),
        nodes: vec![
            matmul("first_product", "a", "b"),
            reduce("first_sum", "first_product"),
            matmul("second_product", "c", "d"),
            reduce("second_sum", "second_product"),
            add("out", "first_sum", "second_sum"),
        ],
        outputs: vec!["out".into()],
    };
    let inputs = HashMap::from([
        ("a".into(), tensor(vec![1.0, 0.0, 0.0, 1.0])),
        ("b".into(), tensor(vec![1.0, 2.0, 3.0, 4.0])),
        ("c".into(), tensor(vec![2.0, 0.0, 0.0, 2.0])),
        ("d".into(), tensor(vec![1.0, 2.0, 3.0, 4.0])),
    ]);
    let (reference, optimized) = compare_execution(&graph, &inputs).expect("executions agree");
    assert_eq!(reference.dispatch_count, 5);
    assert_eq!(optimized.dispatch_count, 5);
    assert_eq!(reference.intermediate_allocations, 4);
    assert_eq!(optimized.intermediate_allocations, 3);
    let compiled = compilation_stats(&optimize(&graph).unwrap().graph).unwrap();
    assert_eq!(compiled.planned_intermediate_buffers, 3);
    assert_eq!(compiled.buffer_reuses, 1);
    assert!(compiled.decisions[0].contains("reused 1 scratch buffer slot"));
    assert_eq!(reference.outputs["out"].data, vec![9.0, 21.0]);
}

#[test]
fn empty_constant_shapes_are_safe_through_transpose_folding() {
    let graph = Graph {
        inputs: Vec::new(),
        constants: vec![constant("empty", vec![0, 1 << 20, 1 << 20], Vec::new())],
        nodes: vec![Node {
            id: "transposed".into(),
            op: Op::Transpose {
                input: "empty".into(),
                axes: vec![0, 2, 1],
            },
        }],
        outputs: vec!["transposed".into()],
    };
    let optimized = optimize(&graph).expect("empty transpose can fold");
    assert_eq!(optimized.folded_constants, 1);
    let inputs = HashMap::new();
    let reference = execute_reference(&graph, &inputs).expect("reference accepts empty tensor");
    let actual = execute_optimized(&graph, &inputs).expect("optimized accepts empty tensor");
    assert_eq!(
        reference.outputs["transposed"].shape,
        vec![0, 1 << 20, 1 << 20]
    );
    assert_eq!(actual.outputs["transposed"].data, Vec::<f32>::new());
}

#[test]
fn graph_validation_rejects_incompatible_shapes_and_duplicate_outputs() {
    let incompatible = Graph {
        inputs: vec![input("a", vec![2, 3]), input("b", vec![4])],
        constants: Vec::new(),
        nodes: vec![add("out", "a", "b")],
        outputs: vec!["out".into()],
    };
    assert!(incompatible.infer().is_err());

    let duplicate = Graph {
        inputs: vec![input("x", vec![1])],
        constants: Vec::new(),
        nodes: Vec::new(),
        outputs: vec!["x".into(), "x".into()],
    };
    assert!(duplicate.infer().is_err());

    let excessive_work = Graph {
        inputs: vec![input("a", vec![1024, 1024]), input("b", vec![1024, 1024])],
        constants: Vec::new(),
        nodes: vec![matmul("out", "a", "b")],
        outputs: vec!["out".into()],
    };
    assert!(excessive_work.infer().is_err());
}

fn input(name: &str, shape: Vec<usize>) -> InputDef {
    InputDef {
        name: name.into(),
        shape,
    }
}

fn constant(name: &str, shape: Vec<usize>, data: Vec<f32>) -> ConstantDef {
    ConstantDef {
        name: name.into(),
        shape,
        data,
    }
}

fn add(id: &str, lhs: &str, rhs: &str) -> Node {
    Node {
        id: id.into(),
        op: Op::Add {
            lhs: lhs.into(),
            rhs: rhs.into(),
        },
    }
}

fn matmul(id: &str, lhs: &str, rhs: &str) -> Node {
    Node {
        id: id.into(),
        op: Op::MatMul {
            lhs: lhs.into(),
            rhs: rhs.into(),
        },
    }
}

fn reduce(id: &str, input: &str) -> Node {
    Node {
        id: id.into(),
        op: Op::ReduceSum {
            input: input.into(),
            axes: vec![1],
            keep_dims: false,
        },
    }
}

fn tensor(data: Vec<f32>) -> Tensor {
    Tensor::new(vec![2, 2], data).unwrap()
}
