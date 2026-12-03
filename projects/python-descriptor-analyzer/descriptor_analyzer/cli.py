"""Command line interface for descriptor analysis."""

import argparse
import json

from .analyzer import query_source, scan_paths


def main() -> int:
    parser = argparse.ArgumentParser(description="Analyze Python attribute and descriptor lookup")
    parser.add_argument("paths", nargs="+", help="Python files or directories to scan")
    parser.add_argument("--max-depth", type=int, default=12, help="maximum inheritance traversal depth")
    parser.add_argument("--max-files", type=int, default=1000, help="maximum Python files to scan")
    parser.add_argument("--format", choices=("json", "text"), default="json")
    parser.add_argument("--class", dest="class_name", help="resolve a queried attribute on this class")
    parser.add_argument("--attribute", help="attribute name to resolve")
    parser.add_argument("--access", choices=("instance", "class"), default="instance")
    args = parser.parse_args()
    if args.class_name or args.attribute:
        if not args.class_name or not args.attribute or len(args.paths) != 1:
            parser.error("queries require exactly one source file or directory, --class, and --attribute")
        from pathlib import Path
        path = Path(args.paths[0])
        if path.is_dir():
            parser.error("attribute queries require a single Python source file")
        result = query_source(path.read_text(encoding="utf-8"), args.class_name, args.attribute,
                             args.access, str(path), max(1, args.max_depth))
    else:
        result = scan_paths(args.paths, max(1, args.max_depth), max(1, args.max_files))
    if args.format == "json":
        print(json.dumps(result, sort_keys=True, indent=2))
    else:
        for finding in result["findings"]:
            location = finding["location"]
            print(f"{finding['file']}:{location['line']}:{location['column']}: "
                  f"{finding['confidence']} {finding['kind']}: {finding['message']}")
        for diagnostic in result["diagnostics"]:
            print(f"{diagnostic.get('file', '<input>')}:{diagnostic['line']}: {diagnostic['message']}")
    return 2 if result.get("diagnostics") else 0


if __name__ == "__main__":
    raise SystemExit(main())
