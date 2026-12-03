"""JSON command-line interface for one speculative sampling round."""

from __future__ import annotations

import argparse
import json
import random
import sys
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from .sampler import sample_batch


def _load_payload(path: str) -> Any:
    if path == "-":
        return json.load(sys.stdin)
    with Path(path).open(encoding="utf-8") as input_file:
        return json.load(input_file)


def _validate_string_tokens(payload: Any) -> None:
    if not isinstance(payload, Mapping) or not isinstance(payload.get("examples"), list):
        raise ValueError("input must be an object with an examples array")
    eos_token = payload.get("eos_token")
    if eos_token is not None and not isinstance(eos_token, str):
        raise ValueError("eos_token must be a string or null")
    for row_index, example in enumerate(payload["examples"]):
        if not isinstance(example, Mapping):
            raise ValueError(f"examples[{row_index}] must be an object")
        tokens = example.get("draft_tokens")
        if not isinstance(tokens, list) or any(not isinstance(token, str) for token in tokens):
            raise ValueError(f"examples[{row_index}].draft_tokens must be an array of strings")
        for field in ("draft_distributions", "target_distributions"):
            rows = example.get(field)
            if not isinstance(rows, list):
                raise ValueError(f"examples[{row_index}].{field} must be an array")
            for position, distribution in enumerate(rows):
                if not isinstance(distribution, Mapping) or any(
                    not isinstance(token, str) for token in distribution
                ):
                    raise ValueError(
                        f"examples[{row_index}].{field}[{position}] must map string tokens to probabilities"
                    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run one probability-correct speculative sampling round from JSON distributions"
    )
    parser.add_argument("input", nargs="?", default="-", help="JSON input path, or - for stdin")
    parser.add_argument("--seed", type=int, default=0, help="seed for the uniform random stream")
    args = parser.parse_args(argv)

    try:
        payload = _load_payload(args.input)
        _validate_string_tokens(payload)
        examples = payload["examples"]
        result = sample_batch(
            [example["draft_tokens"] for example in examples],
            [example["draft_distributions"] for example in examples],
            [example["target_distributions"] for example in examples],
            random_source=random.Random(args.seed),
            eos_token=payload.get("eos_token"),
        )
    except (OSError, json.JSONDecodeError, TypeError, ValueError) as error:
        parser.error(str(error))

    output = {
        "seed": args.seed,
        "random_draws_consumed": result.random_draws_consumed,
        "results": [
            {
                "accepted_prefix": row.accepted_prefix,
                "replacement_token": row.replacement_token,
                "bonus_token": row.bonus_token,
                "emitted_tokens": row.emitted_tokens,
                "random_draws_consumed": row.random_draws_consumed,
                "required_target_positions": row.required_target_positions,
                "terminated_by_eos": row.terminated_by_eos,
            }
            for row in result.results
        ],
    }
    print(json.dumps(output, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
