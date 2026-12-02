"""Command line interface for training and evaluating PQ codebooks."""

import argparse
import json
import sys
from pathlib import Path

from .core import Codebook, encode, evaluate, load_vectors, train


def main() -> int:
    parser = argparse.ArgumentParser(prog="vector-pq")
    commands = parser.add_subparsers(dest="command", required=True)
    fit = commands.add_parser("train", help="train and write a codebook")
    fit.add_argument("vectors")
    fit.add_argument("output")
    fit.add_argument("--subspaces", type=int, required=True)
    fit.add_argument("--clusters", type=int, required=True)
    fit.add_argument("--seed", type=int, default=0)
    fit.add_argument("--max-iterations", type=int, default=100)
    fit.add_argument("--max-rows", type=int, default=1_000_000)
    fit.add_argument("--max-line-bytes", type=int, default=1_000_000)
    score = commands.add_parser("evaluate", help="encode and report held-out reconstruction error")
    score.add_argument("codebook")
    score.add_argument("vectors")
    score.add_argument("--max-rows", type=int, default=1_000_000)
    score.add_argument("--max-line-bytes", type=int, default=1_000_000)
    args = parser.parse_args()
    try:
        if args.command == "train":
            rows = load_vectors(
                args.vectors,
                max_rows=args.max_rows,
                max_line_bytes=args.max_line_bytes,
                subspaces=args.subspaces,
            )
            book = train(
                rows,
                subspaces=args.subspaces,
                clusters=args.clusters,
                seed=args.seed,
                max_iterations=args.max_iterations,
            )
            Path(args.output).write_text(book.to_json(), encoding="utf-8")
            print(json.dumps({"rows": len(rows), "iterations": book.iterations}, sort_keys=True))
        else:
            book = Codebook.from_json(Path(args.codebook).read_text(encoding="utf-8"))
            rows = load_vectors(
                args.vectors,
                dimension=book.dimension,
                subspaces=book.subspaces,
                max_rows=args.max_rows,
                max_line_bytes=args.max_line_bytes,
            )
            metrics = evaluate(rows, book)
            print(json.dumps({**metrics.__dict__, "codes": encode(rows, book)}, sort_keys=True))
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        print(f"vector-pq: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
