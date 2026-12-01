use distributed_quota_ledger::{
    Identity, MemoryStore, QuotaPolicy, QuotaRequest, QuotaStore, Usage,
};
use std::collections::BTreeMap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let store = MemoryStore::new(vec![
        QuotaPolicy {
            id: "tenant-token-minute".into(),
            identity_prefix: vec!["tenant".into(), "demo".into()],
            dimension: "tokens".into(),
            limit: 100,
            window_seconds: 60,
        },
        QuotaPolicy {
            id: "tenant-request-minute".into(),
            identity_prefix: vec!["tenant".into(), "demo".into()],
            dimension: "requests".into(),
            limit: 3,
            window_seconds: 60,
        },
    ])?;
    let trace = [
        ("call-1", 40, 1),
        ("call-2", 50, 2),
        ("call-3", 20, 3),
        ("call-4", 10, 4),
    ];
    let mut admitted = Vec::new();
    for (id, tokens, now) in trace {
        let request = QuotaRequest {
            id: id.into(),
            identity: Identity::new(["tenant", "demo", "user-7"]),
            requested: BTreeMap::from([("requests".into(), 1), ("tokens".into(), tokens)]),
            now,
            reservation_ttl_seconds: 30,
        };
        match store.reserve(&request)? {
            Ok(reservation) => {
                println!("{id}: admitted, reserved {tokens} tokens");
                admitted.push((reservation.id, tokens));
            }
            Err(decision) => println!(
                "{id}: rejected by {} with {} remaining",
                decision
                    .binding
                    .as_ref()
                    .map_or("unknown", |limit| limit.policy_id.as_str()),
                decision.binding.as_ref().map_or(0, |limit| limit.remaining)
            ),
        }
    }
    for (id, estimate) in admitted {
        let actual_tokens = estimate.saturating_sub(5);
        store.commit(
            &id,
            Usage::from([("requests".into(), 1), ("tokens".into(), actual_tokens)]),
            10,
        )?;
        println!("{id}: reconciled to {actual_tokens} actual tokens");
    }
    Ok(())
}
