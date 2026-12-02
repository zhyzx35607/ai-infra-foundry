"""Regenerate the checked-in synthetic sample using its fixed seed."""

import json
import random
from pathlib import Path


def main() -> None:
    rng = random.Random(272)
    records = [
        {"name": "outlier_vector", "shape": [8],
         "values": [-1.0, -0.5, 0.0, 0.5, 1.0, 100.0, -100.0, 0.0]},
        {"name": "channel_matrix", "shape": [2, 4],
         "values": [round(rng.uniform(-1, 1), 6) for _ in range(7)] + [100.0]},
    ]
    destination = Path(__file__).parent / "fixtures" / "synthetic.jsonl"
    destination.write_text("".join(json.dumps(record, separators=(",", ":"), sort_keys=True) + "\n"
                               for record in records), encoding="utf-8")


if __name__ == "__main__":
    main()
