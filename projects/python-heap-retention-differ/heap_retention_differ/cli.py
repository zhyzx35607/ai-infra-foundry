from __future__ import annotations

import argparse
import json
import sys

from .analyzer import SnapshotError, compare_files


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Compare normalized Python heap snapshots offline")
    parser.add_argument("before")
    parser.add_argument("after")
    parser.add_argument("--identity", default="id", help="comma-separated identity fields: id,type,site")
    parser.add_argument("--format", choices=("text", "json"), default="text")
    args = parser.parse_args(argv)
    try:
        result = compare_files(args.before, args.after, tuple(part.strip() for part in args.identity.split(",")))
    except (SnapshotError, OSError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    if args.format == "json":
        print(json.dumps(result, sort_keys=True, indent=2))
    else:
        counts, sizes = result["counts"], result["bytes"]
        print(f"objects: +{counts['new']} -{counts['removed']} ={counts['surviving']} resized={counts['resized']}")
        print(f"bytes: net={sizes['net_growth']} churn={result['churn_bytes']}")
        for row in result["growth_by_type_site"]:
            print(f"growth {row['type']} @ {row['site']}: +{row['bytes']} B")
        for row in result["retention_roots"][:10]:
            print(f"root {row['type']} @ {row['site']}: +{row['retained_growth']} B via {' -> '.join(row['path'])}")
        for diagnostic in result["diagnostics"]:
            print(f"diagnostic: {diagnostic}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
