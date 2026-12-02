"""A deterministic, intentionally bounded PostgreSQL DDL migration planner."""

from __future__ import annotations

import re
from dataclasses import asdict, dataclass

RULESET = "postgresql-14-16-v1"


@dataclass(frozen=True)
class Operation:
    kind: str
    table: str
    detail: str
    sql: str


def _statements(source: str) -> list[str]:
    """Split SQL outside quoted strings and comments, preserving statement text."""
    parts: list[str] = []
    start = 0
    i = 0
    quote: str | None = None
    dollar: str | None = None
    while i < len(source):
        if dollar:
            if source.startswith(dollar, i):
                i += len(dollar)
                dollar = None
                continue
        elif quote:
            if source[i] == quote:
                if quote == "'" and source.startswith("''", i):
                    i += 2
                    continue
                if quote == '"' and source.startswith('""', i):
                    i += 2
                    continue
                quote = None
        elif source.startswith("--", i):
            end = source.find("\n", i)
            i = len(source) if end < 0 else end
            continue
        elif source.startswith("/*", i):
            end = source.find("*/", i + 2)
            if end < 0:
                raise ValueError("unterminated block comment")
            i = end + 2
            continue
        elif source[i] in "'\"":
            quote = source[i]
        elif source[i] == "$":
            match = re.match(r"\$[A-Za-z_0-9]*\$", source[i:])
            if match:
                dollar = match.group(0)
                i += len(dollar)
                continue
        elif source[i] == ";":
            statement = source[start:i].strip()
            if statement:
                parts.append(statement)
            start = i + 1
        i += 1
    if quote or dollar:
        raise ValueError("unterminated quoted value")
    tail = source[start:].strip()
    if tail:
        parts.append(tail)
    return parts


def _split_commas(text: str) -> list[str]:
    result: list[str] = []
    start = depth = 0
    quote: str | None = None
    for i, char in enumerate(text):
        if quote:
            if char == quote:
                quote = None
        elif char in "'\"":
            quote = char
        elif char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
        elif char == "," and depth == 0:
            result.append(text[start:i].strip())
            start = i + 1
    result.append(text[start:].strip())
    return result


def parse_ddl(source: str) -> tuple[list[Operation], list[dict]]:
    operations: list[Operation] = []
    findings: list[dict] = []
    try:
        statements = _statements(source)
    except ValueError as error:
        return [], [{"code": "MALFORMED_SQL", "message": str(error), "statement": 0}]
    for number, sql in enumerate(statements, 1):
        normalized = " ".join(sql.split())
        match = re.fullmatch(r"CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?([\w.\"]+)\s*\((.*)\)", normalized, re.I)
        if match:
            table, body = match.groups()
            for item in _split_commas(body):
                upper = item.upper()
                if re.match(r"(?:CONSTRAINT\s+\S+\s+)?(?:PRIMARY\s+KEY|UNIQUE|CHECK|FOREIGN\s+KEY)\b", upper):
                    kind = "constraint_add"
                    detail = item
                else:
                    column = re.match(r'("(?:[^"]|"")+"|[\w]+)\s+(.+)', item)
                    if not column:
                        findings.append(_unsupported(number, sql, "unrecognized table element"))
                        continue
                    kind = "column_add"
                    detail = column.group(1) + " " + column.group(2)
                operations.append(Operation(kind, table, detail, sql))
            continue
        patterns = [
            (r"ALTER\s+TABLE\s+(?:ONLY\s+)?([\w.\"]+)\s+ADD\s+COLUMN\s+(?:IF\s+NOT\s+EXISTS\s+)?(.+)", "column_add"),
            (r"ALTER\s+TABLE\s+(?:ONLY\s+)?([\w.\"]+)\s+DROP\s+COLUMN\s+(?:IF\s+EXISTS\s+)?([\w\"]+)(?:\s+CASCADE)?", "column_drop"),
            (r"ALTER\s+TABLE\s+(?:ONLY\s+)?([\w.\"]+)\s+ALTER\s+COLUMN\s+([\w\"]+)\s+TYPE\s+(.+)", "column_type"),
            (r"ALTER\s+TABLE\s+(?:ONLY\s+)?([\w.\"]+)\s+ALTER\s+COLUMN\s+([\w\"]+)\s+SET\s+NOT\s+NULL", "not_null"),
            (r"ALTER\s+TABLE\s+(?:ONLY\s+)?([\w.\"]+)\s+ADD\s+(?:CONSTRAINT\s+\S+\s+)?(CHECK|FOREIGN\s+KEY|UNIQUE|PRIMARY\s+KEY)\b(.+)", "constraint_add"),
            (r"ALTER\s+TABLE\s+(?:ONLY\s+)?([\w.\"]+)\s+DROP\s+CONSTRAINT\s+(?:IF\s+EXISTS\s+)?([\w\"]+)", "constraint_drop"),
        ]
        found = False
        for pattern, kind in patterns:
            match = re.fullmatch(pattern, normalized, re.I)
            if match:
                groups = match.groups()
                operations.append(Operation(kind, groups[0], " ".join(groups[1:]), sql))
                found = True
                break
        if found:
            continue
        match = re.fullmatch(r"CREATE\s+(UNIQUE\s+)?INDEX\s+(CONCURRENTLY\s+)?([\w\"]+)\s+ON\s+([\w.\"]+)\s+(.+)", normalized, re.I)
        if match:
            unique, concurrent, name, table, detail = match.groups()
            operations.append(Operation("index_create_concurrently" if concurrent else "index_create", table, f"{name} {detail}" + (" UNIQUE" if unique else ""), sql))
            continue
        match = re.fullmatch(r"ALTER\s+TYPE\s+([\w.\"]+)\s+ADD\s+VALUE\s+'((?:[^']|'')*)'", normalized, re.I)
        if match:
            operations.append(Operation("enum_add_value", match.group(1), match.group(2), sql))
            continue
        findings.append(_unsupported(number, sql, "statement is outside the supported PostgreSQL DDL subset"))
    return operations, findings


def _unsupported(number: int, sql: str, message: str) -> dict:
    return {"code": "UNSUPPORTED_DDL", "message": message, "statement": number, "sql": sql}


def _classify(op: Operation) -> dict:
    rules = {
        "column_add": ("ACCESS EXCLUSIVE", "low", True, "reversible"),
        "column_drop": ("ACCESS EXCLUSIVE", "low", True, "data loss"),
        "column_type": ("ACCESS EXCLUSIVE", "likely", True, "data-dependent"),
        "not_null": ("ACCESS EXCLUSIVE", "possible scan", True, "reversible after remediation"),
        "constraint_add": ("ACCESS EXCLUSIVE", "possible scan", True, "constraint may reject writes"),
        "constraint_drop": ("ACCESS EXCLUSIVE", "low", True, "reversible only if recreated"),
        "index_create": ("SHARE", "none", False, "drop index"),
        "index_create_concurrently": ("SHARE UPDATE EXCLUSIVE", "none", False, "drop index; may leave invalid index"),
        "enum_add_value": ("ACCESS EXCLUSIVE", "none", True, "enum value removal unsupported"),
    }
    lock, rewrite, transactional, rollback = rules[op.kind]
    if op.kind == "column_add" and re.search(r"\bDEFAULT\s+(?!NULL\b|FALSE\b|0\b|'')", op.detail, re.I):
        rewrite = "version-dependent"
    if op.kind == "column_type" and re.search(r"\bUSING\b", op.detail, re.I):
        rewrite = "likely"
    return {"lock": lock, "rewrite": rewrite, "transactional": transactional, "rollback": rollback}


def analyze(sql: str) -> dict:
    operations, findings = parse_ddl(sql)
    phases = []
    for index, operation in enumerate(operations, 1):
        phases.append({"order": index, "name": "concurrent_index" if operation.kind == "index_create_concurrently" else "schema_change", "operation": asdict(operation), "risk": _classify(operation)})
    for finding in findings:
        finding.setdefault("severity", "high")
    return {"ruleset": RULESET, "operations": [asdict(operation) for operation in operations], "phases": phases, "findings": findings,
            "summary": {"operation_count": len(operations), "finding_count": len(findings), "risk": "unsupported" if findings else _overall(operations)}}


def _overall(operations: list[Operation]) -> str:
    if any(_classify(op)["rewrite"] in ("likely", "version-dependent") for op in operations):
        return "high"
    if any(op.kind in ("column_drop", "constraint_add", "not_null") for op in operations):
        return "medium"
    return "low"
