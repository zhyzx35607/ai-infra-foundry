#!/usr/bin/env python3
import json
import sys

for line in sys.stdin:
    record = json.loads(line)
    tokens = []
    for part in record["text"].split():
        start = record["text"].index(part, tokens[-1]["end"] if tokens else 0)
        token_id = sum(part.encode("utf-8")) + (1 if part == "beta" else 0)
        tokens.append({"id": token_id, "start": start, "end": start + len(part), "special": False})
    print(json.dumps({"version": 1, "tokens": tokens}, separators=(",", ":")), flush=True)
