"""Command-line interface for the index advisor."""

import argparse
import json
import sys

from .advisor import InputError, advise, load_input


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Rank SQL index candidates from an offline workload"
    )
    parser.add_argument("input", help="JSON workload and table statistics")
    parser.add_argument("--storage-budget-bytes", type=int, default=1_000_000)
    args = parser.parse_args()
    try:
        result = advise(load_input(args.input), args.storage_budget_bytes)
    except InputError as exc:
        parser.error(str(exc))
    json.dump(result, sys.stdout, indent=2, sort_keys=True)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
