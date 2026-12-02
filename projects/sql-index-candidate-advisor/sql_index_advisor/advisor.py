"""Bounded SQL parsing and deterministic index candidate scoring."""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any


class InputError(ValueError):
    """Invalid workload or statistics input."""


@dataclass(frozen=True)
class Query:
    query_id: str
    sql: str
    frequency: float


@dataclass(frozen=True)
class Table:
    name: str
    rows: int
    bytes_per_row: int
    write_rate: float
    columns: dict[str, int]


@dataclass
class Candidate:
    table: str
    columns: tuple[str, ...]
    evidence: list[dict[str, Any]]
    benefit: float
    write_cost: float
    size_bytes: int
    score: float


IDENT = r"[A-Za-z_][A-Za-z0-9_]*"
TABLE_REF = re.compile(rf"(?i)\b(FROM|JOIN)\s+({IDENT})(?:\s+(?:AS\s+)?({IDENT}))?")
CLAUSE = re.compile(r"(?is)\b(WHERE|ON|ORDER\s+BY|GROUP\s+BY|LIMIT)\b")
ATOM = re.compile(rf"(?i)^\s*(?:\w+\.)?({IDENT})\s*(?:=|<|>|<=|>=|LIKE|IN\s*\()")


def load_input(path: str | Path) -> dict[str, Any]:
    try:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise InputError(f"cannot read JSON input: {exc}") from exc
    if (
        not isinstance(data, dict)
        or not isinstance(data.get("queries"), list)
        or not isinstance(data.get("tables"), list)
    ):
        raise InputError("input must contain queries and tables arrays")
    return data


def _validate(data: dict[str, Any]) -> tuple[list[Query], dict[str, Table]]:
    queries: list[Query] = []
    seen: set[str] = set()
    for row in data["queries"]:
        if not isinstance(row, dict) or not all(key in row for key in ("id", "sql", "frequency")):
            raise InputError("each query requires id, sql, and frequency")
        query_id, sql = row["id"], row["sql"]
        frequency = row["frequency"]
        if (
            not isinstance(query_id, str)
            or not query_id
            or query_id in seen
            or not isinstance(sql, str)
        ):
            raise InputError("query ids must be unique strings and SQL must be a string")
        if isinstance(frequency, bool) or not isinstance(frequency, (int, float)) or frequency < 0:
            raise InputError(f"query {query_id}: frequency must be a nonnegative number")
        if len(sql) > 10000 or ";" in sql.rstrip().rstrip(";"):
            raise InputError(f"query {query_id}: SQL must be one bounded statement")
        seen.add(query_id)
        queries.append(Query(query_id, sql, float(frequency)))
    tables: dict[str, Table] = {}
    for row in data["tables"]:
        try:
            name, rows, width, write_rate = (
                row["name"],
                row["rows"],
                row["bytes_per_row"],
                row.get("write_rate", 0),
            )
            raw_columns = row["columns"]
            if (
                not isinstance(name, str)
                or not re.fullmatch(IDENT, name, re.IGNORECASE)
                or name in tables
            ):
                raise ValueError
            if any(isinstance(n, bool) or not isinstance(n, int) or n < 0 for n in (rows, width)):
                raise ValueError
            if (
                isinstance(write_rate, bool)
                or not isinstance(write_rate, (int, float))
                or write_rate < 0
            ):
                raise ValueError
            if not isinstance(raw_columns, dict) or not raw_columns:
                raise ValueError
            columns = {}
            for column, size in raw_columns.items():
                if (
                    not re.fullmatch(IDENT, column, re.IGNORECASE)
                    or isinstance(size, bool)
                    or not isinstance(size, int)
                    or size <= 0
                ):
                    raise ValueError
                columns[column.lower()] = size
            tables[name.lower()] = Table(name, rows, width, float(write_rate), columns)
        except (KeyError, TypeError, ValueError) as exc:
            raise InputError(
                "each table requires valid name, rows, bytes_per_row, columns, and optional write_rate"
            ) from exc
    if not queries or not tables:
        raise InputError("queries and tables must be non-empty")
    return queries, tables


def _extract(
    query: Query, tables: dict[str, Table]
) -> tuple[list[tuple[str, tuple[str, ...], str]], str | None]:
    sql = query.sql.strip()
    if not re.match(r"(?is)^SELECT\b", sql) or re.search(
        r"(?i)\b(UNION|INTERSECT|EXCEPT|WITH|HAVING|WINDOW|OVER)\b", sql
    ):
        return [], "unsupported statement or SQL feature"
    refs = list(TABLE_REF.finditer(sql))
    if not refs:
        return [], "no supported FROM/JOIN table reference"
    aliases: dict[str, str] = {}
    for ref in refs:
        table = ref.group(2).lower()
        alias = ref.group(3)
        if table not in tables:
            return [], f"unknown table {ref.group(2)}"
        aliases[(alias or ref.group(2)).lower()] = table
        aliases[table] = table
    candidates: list[tuple[str, tuple[str, ...], str]] = []
    clauses = list(CLAUSE.finditer(sql))
    for index, match in enumerate(clauses):
        kind = re.sub(r"\s+", " ", match.group(1).upper())
        end = clauses[index + 1].start() if index + 1 < len(clauses) else len(sql)
        body = sql[match.end() : end].strip()
        if kind == "LIMIT":
            continue
        if kind in ("WHERE", "ON"):
            # Only AND-connected, simple comparisons are supported. OR changes the semantics.
            if re.search(r"(?i)\b(OR|BETWEEN|NOT|IS|EXISTS|SELECT)\b", body):
                return [], f"unsupported {kind} expression"
            groups = [part.strip(" ()") for part in re.split(r"(?i)\bAND\b", body)]
            for atom in groups:
                found = ATOM.match(atom)
                if not found:
                    return [], f"unsupported {kind} predicate"
                expr = atom[: found.start(1)].strip()
                qualifier = expr[:-1].split(".")[-1].lower() if expr.endswith(".") else None
                col = found.group(1).lower()
                if qualifier:
                    table = aliases.get(qualifier)
                    if table is None:
                        return [], f"unknown table qualifier {qualifier}"
                    targets = [table]
                else:
                    targets = [t for t, spec in tables.items() if col in spec.columns]
                    if len(targets) != 1:
                        return [], f"ambiguous or unknown column {col}"
                table = targets[0]
                if col not in tables[table].columns:
                    return [], f"unknown column {col} on {tables[table].name}"
                candidates.append((table, (col,), "filter" if kind == "WHERE" else "join"))
        else:
            # ORDER BY supports a comma-separated list of bare columns with optional direction.
            cols = []
            for part in body.split(","):
                found = re.fullmatch(
                    rf"\s*(?:({IDENT})\.)?({IDENT})(?:\s+(?:ASC|DESC))?\s*", part, re.IGNORECASE
                )
                if not found:
                    return [], "unsupported ordered-column expression"
                qualifier, col = found.group(1), found.group(2).lower()
                table = aliases.get((qualifier or "").lower()) if qualifier else None
                if table is None:
                    possible = [t for t, spec in tables.items() if col in spec.columns]
                    if len(possible) != 1:
                        return [], f"ambiguous or unknown ordered column {col}"
                    table = possible[0]
                if col not in tables[table].columns:
                    return [], f"unknown ordered column {col} on {tables[table].name}"
                cols.append((table, col))
            if cols and len({table for table, _ in cols}) == 1:
                candidates.append((cols[0][0], tuple(col for _, col in cols), "order"))
            elif cols:
                return [], "ORDER BY columns span multiple tables"
    # Ensure SQL has no unsupported clauses hidden between recognized clauses.
    residue = CLAUSE.sub(" ", sql)
    if re.search(r"(?i)\b(GROUP\s+BY|ORDER\s+BY)\b", residue):
        return [], "unsupported SQL clause"
    return candidates, None


def advise(data: dict[str, Any], storage_budget_bytes: int = 1_000_000) -> dict[str, Any]:
    if (
        isinstance(storage_budget_bytes, bool)
        or not isinstance(storage_budget_bytes, int)
        or storage_budget_bytes < 0
    ):
        raise InputError("storage budget must be a nonnegative integer")
    queries, tables = _validate(data)
    aggregated: dict[tuple[str, tuple[str, ...]], dict[str, Any]] = {}
    diagnostics = []
    for query in queries:
        extracted, error = _extract(query, tables)
        if error:
            diagnostics.append({"query_id": query.query_id, "reason": error})
            continue
        for table, cols, pattern in extracted:
            # Extend single-column candidates to ordered composite prefixes when workload evidence agrees.
            key = (table, cols)
            item = aggregated.setdefault(key, {"evidence": {}, "patterns": set()})
            item["evidence"][query.query_id] = query.frequency
            item["patterns"].add(pattern)
        # A filter followed by an ordering on the same table can share one useful composite prefix.
        filters = [
            (table, cols) for table, cols, pattern in extracted if pattern in ("filter", "join")
        ]
        orders = [(table, cols) for table, cols, pattern in extracted if pattern == "order"]
        for table, filter_cols in filters:
            for ordered_table, order_cols in orders:
                if table == ordered_table:
                    composite = tuple(dict.fromkeys((*filter_cols, *order_cols)))
                    if len(composite) > 1:
                        item = aggregated.setdefault(
                            (table, composite), {"evidence": {}, "patterns": set()}
                        )
                        item["evidence"][query.query_id] = query.frequency
                        item["patterns"].update(("filter", "order", "composite_prefix"))
    ranked = []
    rejected = []
    for (table_name, cols), item in aggregated.items():
        table = tables[table_name]
        frequency = sum(item["evidence"].values())
        size = table.rows * sum(table.columns[col] for col in cols)
        benefit = frequency * (1.0 + 0.25 * (len(cols) - 1))
        write_cost = table.write_rate * (
            0.5 + sum(table.columns[c] for c in cols) / max(table.bytes_per_row, 1)
        )
        score = benefit - write_cost
        candidate = Candidate(
            table.name,
            cols,
            [
                {"query_id": qid, "frequency": freq}
                for qid, freq in sorted(item["evidence"].items())
            ],
            benefit,
            write_cost,
            size,
            score,
        )
        record = {
            "table": candidate.table,
            "columns": list(candidate.columns),
            "benefit": round(benefit, 6),
            "write_cost": round(write_cost, 6),
            "size_bytes": size,
            "score": round(score, 6),
            "patterns": sorted(item["patterns"]),
            "evidence": candidate.evidence,
        }
        if score <= 0:
            rejected.append(
                {**record, "reason": "write cost is at least the estimated read benefit"}
            )
        elif size > storage_budget_bytes:
            rejected.append(
                {**record, "reason": f"exceeds storage budget of {storage_budget_bytes} bytes"}
            )
        else:
            ranked.append(record)
    ranked.sort(
        key=lambda row: (-row["score"], -row["benefit"], row["table"].lower(), row["columns"])
    )
    rejected.sort(key=lambda row: (-row["score"], row["table"].lower(), row["columns"]))
    return {
        "storage_budget_bytes": storage_budget_bytes,
        "recommendations": ranked,
        "rejected": rejected,
        "diagnostics": diagnostics,
    }
