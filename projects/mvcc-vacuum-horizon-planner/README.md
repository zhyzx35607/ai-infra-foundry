# MVCC Vacuum Horizon Planner

Computes an exclusive transaction-ID vacuum cutoff from the oldest unassigned transaction, active snapshot visibility ranges, replication acknowledgements, prepared transactions, and a policy retention floor. The policy floor caps how far the cutoff may advance. Each constraint is reported independently and all constraints tied at the effective cutoff are identified as blockers.

Transaction IDs are positive `u64` values. Snapshot visibility ranges are half-open `[start, end)` ranges and must fall below `oldest_unassigned`. Replication consumers may reclaim through their acknowledged ID, so their cutoff is `acknowledged_through + 1`. A key group retains the newest predecessor below the cutoff alongside all versions at or above it, preserving the visible row state. Byte totals and growth projections use checked `u64` arithmetic.

Run the deterministic fixture with `cargo run --offline --manifest-path projects/mvcc-vacuum-horizon-planner/Cargo.toml -- projects/mvcc-vacuum-horizon-planner/fixtures/stale-consumer.json`. Removing the `stale` consumer advances the cutoff from 3 to 7 and releases 180 bytes in the sample version inventory. Provide a JSON input path as the first argument or pipe JSON to stdin.
