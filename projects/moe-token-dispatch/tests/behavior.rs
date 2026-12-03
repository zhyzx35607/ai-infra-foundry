use moe_token_dispatch::{
    pack_routes, route_tokens, weighted_inverse_scatter, GateNormalization, OverflowPolicy,
    RouteError, RouterConfig,
};

#[test]
fn top_k_ties_are_stable_and_selected_weights_are_normalized() {
    let config = RouterConfig {
        experts: 3,
        top_k: 2,
        capacities: vec![1, 1, 1],
        normalization: GateNormalization::SelectedSoftmax,
        overflow_policy: OverflowPolicy::Reject,
    };
    let routed = route_tokens(&[1.0, 1.0, 0.0], 1, &config).unwrap();

    assert_eq!(routed.assignments[0].expert_index, 0);
    assert_eq!(routed.assignments[1].expert_index, 1);
    assert!((routed.assignments[0].weight + routed.assignments[1].weight - 1.0).abs() < 1e-6);
}

#[test]
fn full_softmax_drop_is_observable_and_reject_reports_first_overflow() {
    let drop_config = RouterConfig {
        experts: 3,
        top_k: 2,
        capacities: vec![1, 0, 1],
        normalization: GateNormalization::FullSoftmax,
        overflow_policy: OverflowPolicy::Drop,
    };
    let logits = [5.0, 0.0, -2.0, 5.0, 0.0, -2.0];
    let routed = route_tokens(&logits, 2, &drop_config).unwrap();
    assert_eq!(routed.dropped_routes, 3);
    assert_eq!(routed.counts_by_expert, vec![1, 0, 0]);
    assert!(routed.assignments[0].weight < 1.0);

    let reject_config = RouterConfig {
        capacities: vec![1, 3, 3],
        overflow_policy: OverflowPolicy::Reject,
        ..drop_config
    };
    assert!(matches!(
        route_tokens(&logits, 2, &reject_config),
        Err(RouteError::CapacityExceeded {
            token_index: 1,
            expert_index: 0,
            capacity: 1,
        })
    ));
}

#[test]
fn packing_budget_and_weighted_scatter_preserve_repeated_and_unrouted_tokens() {
    let config = RouterConfig {
        experts: 2,
        top_k: 2,
        capacities: vec![2, 1],
        normalization: GateNormalization::SelectedSoftmax,
        overflow_policy: OverflowPolicy::Drop,
    };
    let routed = route_tokens(&[0.0; 6], 3, &config).unwrap();
    assert_eq!(routed.dropped_routes, 3);
    let packed = pack_routes(&routed, 1_024).unwrap();
    assert_eq!(packed.token_indices, vec![0, 1, 0]);
    assert_eq!(packed.expert_offsets, vec![0, 2, 3]);
    assert!(pack_routes(&routed, packed.allocation_bytes - 1).is_err());

    let output = weighted_inverse_scatter(&packed, &[2.0, 4.0, 10.0, 20.0, 6.0, 8.0], 2).unwrap();
    assert_eq!(output, vec![4.0, 6.0, 5.0, 10.0, 0.0, 0.0]);
}

#[test]
fn non_finite_logits_are_rejected_with_their_location() {
    let config = RouterConfig {
        experts: 2,
        top_k: 1,
        capacities: vec![1, 1],
        normalization: GateNormalization::SelectedSoftmax,
        overflow_policy: OverflowPolicy::Drop,
    };
    assert!(matches!(
        route_tokens(&[0.0, f32::NAN], 1, &config),
        Err(RouteError::NonFiniteLogit {
            token_index: 0,
            expert_index: 1,
        })
    ));
}
