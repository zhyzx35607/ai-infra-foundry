# SQL Migration Risk Planner

The planner analyzes a bounded PostgreSQL DDL subset without connecting to a database. It handles table creation, adding and dropping columns, column type changes, setting NOT NULL, adding and dropping constraints, index creation (including `CONCURRENTLY`), and enum value addition. Unsupported statements are reported as high-severity findings. Its explicit rule set is `postgresql-14-16-v1`.

Run `python -m sql_migration_risk_planner migration.sql` from this directory, or pipe SQL to the command. Add `--before old.sql --after new.sql` to include a deterministic diff of supported tables, columns, column types, indexes, and constraints. The comparison includes machine-readable findings and ordered expand, index-build, validation, rewrite, and contract phases. Run `python -m sql_migration_risk_planner --benchmark --iterations 10` for the synthetic batch benchmark. Elapsed time is reported for measurement, while batch counts and rule results are deterministic.
