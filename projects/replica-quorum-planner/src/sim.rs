use crate::{Cluster, FaultState, Operation, OperationKind, OperationResult, Outcome, Policy};
use std::collections::BTreeMap;

/// Simulate operations in input order. Time is a deterministic logical clock: each
/// operation starts when the previous one completes or times out.
pub fn simulate(
    cluster: &Cluster,
    policy: &Policy,
    ops: &[Operation],
    fault: &FaultState,
) -> Result<Vec<OperationResult>, String> {
    cluster.validate()?;
    policy.validate(cluster.replicas.len())?;
    if ops.len() > crate::MAX_OPERATIONS {
        return Err(format!("operation count exceeds {}", crate::MAX_OPERATIONS));
    }
    for op in ops {
        op.validate()?;
    }

    let mut clock = 0u64;
    let mut versions: BTreeMap<String, u64> = BTreeMap::new();
    let mut results = Vec::with_capacity(ops.len());
    for op in ops {
        let quorum = match op.kind {
            OperationKind::Read => policy.read_quorum,
            OperationKind::Write => policy.write_quorum,
        };
        let mut events: Vec<(u64, &str)> = Vec::new();
        for replica in &cluster.replicas {
            let recovering = fault
                .recover_at_ms
                .get(&replica.id)
                .is_some_and(|at| clock < *at);
            if recovering
                || (fault.unavailable.contains(&replica.id)
                    && !fault.recover_at_ms.contains_key(&replica.id))
            {
                continue;
            }
            // The first component is the client's component. This convention makes
            // partition behavior deterministic despite the model having no client id.
            if let Some(client_component) = fault.partitions.first() {
                if !client_component.contains(&replica.id) {
                    continue;
                }
            }
            events.push((replica.latency_ms, replica.id.as_str()));
        }
        events.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
        let completed = events.len() >= quorum && events[quorum - 1].0 <= policy.timeout_ms;
        let latency = if completed {
            events[quorum - 1].0
        } else {
            policy.timeout_ms
        };
        let mut repair_replicas = 0;
        let explanation;
        if completed {
            if matches!(op.kind, OperationKind::Write) {
                for &(delay, id) in &events {
                    if delay <= latency {
                        versions.insert(format!("{}:{id}", op.key), op.value_version);
                    }
                }
                explanation = format!(
                    "write quorum {quorum} completed from {} reachable replicas",
                    events.iter().filter(|e| e.0 <= latency).count()
                );
            } else {
                let newest = events
                    .iter()
                    .map(|(_, id)| *versions.get(&format!("{}:{id}", op.key)).unwrap_or(&0))
                    .max()
                    .unwrap_or(0);
                repair_replicas = events
                    .iter()
                    .filter(|(_, id)| {
                        *versions.get(&format!("{}:{id}", op.key)).unwrap_or(&0) < newest
                    })
                    .count();
                // The requested version represents the value returned by the workload;
                // merge it with observed replica state for subsequent operations.
                let newest = newest.max(op.value_version);
                for &(_, id) in &events {
                    versions.insert(format!("{}:{id}", op.key), newest);
                }
                explanation = format!("read quorum {quorum} completed; repaired {repair_replicas} stale reachable replicas");
            }
        } else {
            // Timed-out writes can reach replicas before the deadline, as in a real
            // asynchronous system, but the operation is not reported as committed.
            if matches!(op.kind, OperationKind::Write) {
                for &(delay, id) in &events {
                    if delay <= policy.timeout_ms {
                        versions.insert(format!("{}:{id}", op.key), op.value_version);
                    }
                }
            }
            explanation = format!(
                "quorum {quorum} infeasible: {} reachable replicas respond by timeout {} ms",
                events.iter().filter(|e| e.0 <= policy.timeout_ms).count(),
                policy.timeout_ms
            );
        }
        clock = clock.saturating_add(latency);
        results.push(OperationResult {
            outcome: if completed {
                Outcome::Completed
            } else {
                Outcome::Unavailable
            },
            latency_ms: latency,
            repair_replicas,
            explanation,
        });
    }
    Ok(results)
}
