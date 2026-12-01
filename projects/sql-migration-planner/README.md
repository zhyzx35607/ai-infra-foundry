# SQL Migration Planner

A static planner for a bounded SQL subset. It does not connect to a database or apply migrations.

Supported statements include `CREATE TABLE`, `DROP TABLE`, `ALTER TABLE ... ADD/DROP COLUMN`, `ALTER TABLE ... ADD/DROP CONSTRAINT`, and `CREATE/DROP INDEX`. Table declarations can include inline or table-level `REFERENCES` clauses. Unsupported statements produce an explicit diagnostic and a nonzero exit.

Run with a file or stdin:

```sh
cargo run -- --json migration.sql
cat migration.sql | cargo run
```

JSON output is deterministic. Diagnostics identify unsupported syntax, missing references, conflicting operations, dependent destructive changes, and foreign-key cycles. The rollout phases are `expand`, `backfill`, and `contract`, with a qualitative lock-risk category and rationale for every planned operation.
