"""Command-line interface for offline model lineage audits."""

from __future__ import annotations

import argparse
import json
import sys
from collections.abc import Sequence
from pathlib import Path

from .auditor import audit


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Audit model-card lineage from local JSON records.")
    parser.add_argument("bundle", type=Path, help="Input bundle JSON file")
    parser.add_argument("--min-severity", choices=("info", "warning", "error"), default="info")
    args = parser.parse_args(argv)
    try:
        document = json.loads(args.bundle.read_text(encoding="utf-8"))
        if not isinstance(document, dict):
            raise TypeError("bundle root must be a JSON object")
        order = {"info": 0, "warning": 1, "error": 2}
        findings = [item for item in audit(document, args.bundle.parent) if order[item["severity"]] >= order[args.min_severity]]
        result = {"schema_version": "1.0", "findings": findings, "summary": {"count": len(findings), "by_severity": {severity: sum(item["severity"] == severity for item in findings) for severity in ("error", "warning", "info")}}}
        json.dump(result, sys.stdout, sort_keys=True, indent=2)
        sys.stdout.write("\n")
        return 1 if any(item["severity"] == "error" for item in findings) else 0
    except (OSError, json.JSONDecodeError, ValueError, TypeError) as exc:
        print(json.dumps({"error": str(exc)}, sort_keys=True), file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
