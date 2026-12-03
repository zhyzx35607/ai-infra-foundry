use rendezvous_shard_planner::{
    compare, place_capacity_aware, place_unbounded, weighted_rendezvous_score, Node,
};

fn keys(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("key-{index:05}")).collect()
}

fn node(id: &str, weight: f64, capacity: usize) -> Node {
    Node::new(id, weight, capacity, true)
}

#[test]
fn rendezvous_placement_is_repeatable_and_rebalances_only_for_changed_nodes() {
    let keys = keys(1_000);
    let original = vec![
        node("a", 1.0, 2_000),
        node("b", 1.0, 2_000),
        node("c", 1.0, 2_000),
    ];
    let before = place_unbounded(&keys, &original, 42).unwrap();
    let repeated = place_unbounded(&keys, &original, 42).unwrap();
    assert_eq!(before.assignments, repeated.assignments);

    let mut with_new_node = original.clone();
    with_new_node.push(node("d", 1.0, 2_000));
    let added = place_unbounded(&keys, &with_new_node, 42).unwrap();
    let add_report = compare(&before, &added);
    assert!(add_report.moved > 0);
    assert!(add_report
        .moved_keys
        .iter()
        .all(|key| added.assignments.get(key).is_some_and(|owner| owner == "d")));
    assert_eq!(add_report.moved, add_report.moved_keys.len());

    let without_node =
        place_unbounded(&keys, &[original[0].clone(), original[1].clone()], 42).unwrap();
    let remove_report = compare(&before, &without_node);
    for (key, old_owner) in &before.assignments {
        if old_owner != "c" {
            assert_eq!(without_node.assignments.get(key), Some(old_owner));
        }
    }
    assert_eq!(
        remove_report.moved,
        before
            .assignments
            .values()
            .filter(|owner| owner.as_str() == "c")
            .count()
    );
}

#[test]
fn weighted_score_is_repeatable_and_rewards_higher_weight() {
    let baseline = weighted_rendezvous_score("key", "node", 1.0, 31).unwrap();
    let repeated = weighted_rendezvous_score("key", "node", 1.0, 31).unwrap();
    let heavier = weighted_rendezvous_score("key", "node", 4.0, 31).unwrap();

    assert_eq!(baseline, repeated);
    assert!(heavier < baseline);
}

#[test]
fn capacity_mode_respects_capacity_and_bounds_overload() {
    let keys = keys(5);
    let nodes = vec![node("a", 1.0, 2), node("b", 1.0, 2)];
    let placement = place_capacity_aware(&keys, &nodes, 7, 1).unwrap();

    assert_eq!(placement.assignments.len(), keys.len());
    assert_eq!(placement.loads.values().sum::<usize>(), keys.len());
    assert_eq!(placement.overloaded.values().sum::<usize>(), 1);
    for node in &nodes {
        let load = placement.loads.get(&node.id).copied().unwrap_or_default();
        let overload = placement
            .overloaded
            .get(&node.id)
            .copied()
            .unwrap_or_default();
        assert_eq!(overload, load.saturating_sub(node.capacity));
        assert!(overload <= 1);
    }

    assert!(place_capacity_aware(&keys, &nodes, 7, 0).is_err());
}

#[test]
fn invalid_node_sets_are_rejected() {
    let keys = keys(4);
    assert!(place_unbounded(&keys, &[node("zero", 0.0, 10)], 1).is_err());
    assert!(place_unbounded(
        &keys,
        &[node("duplicate", 1.0, 10), node("duplicate", 2.0, 10)],
        1
    )
    .is_err());
    assert!(place_unbounded(&keys, &[Node::new("down", 1.0, 10, false)], 1).is_err());
}

#[test]
fn movement_report_counts_changed_and_added_or_removed_keys() {
    let before_keys = vec![
        "shared-a".to_string(),
        "shared-b".to_string(),
        "removed".to_string(),
    ];
    let after_keys = vec![
        "shared-a".to_string(),
        "shared-b".to_string(),
        "added".to_string(),
    ];
    let before = place_unbounded(&before_keys, &[node("old", 1.0, 10)], 9).unwrap();
    let after = place_unbounded(&after_keys, &[node("new", 1.0, 10)], 9).unwrap();

    let report = compare(&before, &after);
    assert_eq!(report.moved, 2);
    assert_eq!(report.unchanged, 0);
    assert_eq!(report.added, 1);
    assert_eq!(report.removed, 1);
    assert_eq!(report.moved_keys, vec!["shared-a", "shared-b"]);
    assert!((report.movement_ratio - 1.0).abs() < f64::EPSILON);
    assert_eq!(report.loads_before, before.loads);
    assert_eq!(report.loads_after, after.loads);
}
