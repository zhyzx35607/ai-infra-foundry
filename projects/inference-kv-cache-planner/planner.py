#!/usr/bin/env python3
"""Offline SLO-aware KV-cache placement simulator."""
from __future__ import annotations

import argparse
import json
import math
import random
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

MAX_ARRIVALS = 100_000


@dataclass
class Pool:
    id: str
    blocks: int
    pinned: int
    used: dict[str, int] = field(default_factory=dict)

    @property
    def free(self) -> int:
        return self.blocks - self.pinned - sum(self.used.values())


@dataclass
class Request:
    id: str
    model: str
    blocks: int
    priority: int
    arrival: int
    done: int
    tokens: int
    allocation: dict[str, int]
    target_blocks: int


def validate(workload: dict[str, Any]) -> None:
    pools = workload.get("pools")
    models = workload.get("models")
    trace = workload.get("trace")
    if not isinstance(pools, list) or not pools or not isinstance(models, dict) or not models:
        raise ValueError("workload needs nonempty pools and models")
    if not isinstance(trace, list) or len(trace) > MAX_ARRIVALS:
        raise ValueError(f"trace must contain at most {MAX_ARRIVALS} arrivals")
    ids: set[str] = set()
    for pool in pools:
        if not isinstance(pool.get("id"), str) or pool["id"] in ids:
            raise ValueError("pool ids must be unique strings")
        ids.add(pool["id"])
        if not isinstance(pool.get("blocks"), int) or pool["blocks"] < 1:
            raise ValueError("pool capacity must be a positive block count")
        if not isinstance(pool.get("pinned_blocks", 0), int) or not 0 <= pool.get("pinned_blocks", 0) <= pool["blocks"]:
            raise ValueError("pinned reservation must fit pool capacity")
    for model in models.values():
        if not isinstance(model.get("block_tokens"), int) or model["block_tokens"] < 1:
            raise ValueError("model block_tokens must be positive")
    if not math.isfinite(workload.get("latency_budget_ms", math.nan)) or workload["latency_budget_ms"] < 0:
        raise ValueError("latency_budget_ms must be finite and nonnegative")
    for key, default in (("growth_ms_per_token", 0.02), ("recompute_ms_per_token", 0.05)):
        rate = workload.get(key, default)
        if not isinstance(rate, (int, float)) or not math.isfinite(rate) or rate < 0:
            raise ValueError(f"{key} must be finite and nonnegative")
    seen: set[str] = set()
    for arrival in trace:
        if not isinstance(arrival.get("at"), int) or arrival["at"] < 0:
            raise ValueError("arrival times must be nonnegative integers")
        if arrival.get("model") not in models or not isinstance(arrival.get("id"), str):
            raise ValueError("arrival requires a known model and string id")
        if arrival["id"] in seen:
            raise ValueError(f"duplicate request id {arrival['id']}")
        seen.add(arrival["id"])
        if any(not isinstance(arrival.get(key), int) or arrival[key] < 0 for key in ("prompt_tokens", "output_tokens")):
            raise ValueError("prompt and output token counts must be nonnegative integers")


def _place(pools: list[Pool], allocations: dict[str, int], count: int, strategy: str) -> bool:
    available = [pool for pool in pools if pool.free >= count]
    if not available:
        return False
    if strategy == "first_fit_lru":
        selected = min(available, key=lambda pool: pool.id)
    else:
        selected = min(available, key=lambda pool: (pool.free - count, pool.id))
    selected.used["@pending"] = selected.used.get("@pending", 0) + count
    allocations[selected.id] = allocations.get(selected.id, 0) + count
    return True


def simulate(workload: dict[str, Any], strategy: str) -> dict[str, Any]:
    validate(workload)
    if strategy not in {"first_fit_lru", "best_fit_priority"}:
        raise ValueError(f"unknown policy {strategy}")
    rng = random.Random(workload.get("seed", 0))
    del rng  # Seed is retained in the workload contract for deterministic future trace generation.
    pools = [Pool(p["id"], p["blocks"], p.get("pinned_blocks", 0)) for p in workload["pools"]]
    capacity = sum(pool.blocks for pool in pools)
    pinned = sum(pool.pinned for pool in pools)
    active: dict[str, Request] = {}
    failures: dict[str, int] = {}
    admitted = rejected = preemptions = recomputed = peak = violations = growth_failures = 0
    frag_total = latency_total = 0.0
    samples = 0
    growth_ms = workload.get("growth_ms_per_token", 0.02)
    recompute_ms = workload.get("recompute_ms_per_token", 0.05)
    budget = workload["latency_budget_ms"]
    for arrival in sorted(workload["trace"], key=lambda item: (item["at"], item["id"])):
        for request_id in [rid for rid, req in active.items() if req.done <= arrival["at"]]:
            _release(active.pop(request_id), pools)
        model = workload["models"][arrival["model"]]
        block_tokens = model["block_tokens"]
        prompt = arrival["prompt_tokens"]
        total_tokens = prompt + arrival["output_tokens"]
        initial_blocks = math.ceil(prompt / block_tokens)
        target_blocks = math.ceil(total_tokens / block_tokens)
        allocation: dict[str, int] = {}
        if strategy == "best_fit_priority":
            while not any(pool.free >= initial_blocks for pool in pools):
                victims = [r for r in active.values() if r.priority < arrival.get("priority", 0)]
                if not victims:
                    break
                victim = min(victims, key=lambda r: (r.priority, r.arrival, r.id))
                _release(active.pop(victim.id), pools)
                recomputed += victim.tokens
                preemptions += 1
        if not _place(pools, allocation, initial_blocks, strategy):
            free = sum(pool.free for pool in pools)
            reason = "capacity" if free < initial_blocks else "fragmentation"
            failures[reason] = failures.get(reason, 0) + 1
            rejected += 1
            continue
        for pool in pools:
            if "@pending" in pool.used:
                pool.used[arrival["id"]] = pool.used.pop("@pending")
        request = Request(arrival["id"], arrival["model"], block_tokens, arrival.get("priority", 0), arrival["at"], arrival["at"] + max(total_tokens, 1), prompt, allocation, target_blocks)
        active[request.id] = request
        admitted += 1
        # Model output growth block by block. A failed growth preempts lower-priority
        # requests under the priority policy, or records an explicit growth failure.
        for _ in range(target_blocks - initial_blocks):
            if not _place(pools, request.allocation, 1, strategy):
                if strategy == "best_fit_priority":
                    victims = sorted((r for r in active.values() if r.id != request.id and r.priority < request.priority), key=lambda r: (r.priority, r.arrival, r.id))
                    if victims:
                        victim = victims[0]
                        _release(active.pop(victim.id), pools)
                        recomputed += victim.tokens
                        preemptions += 1
                if not _place(pools, request.allocation, 1, strategy):
                    free = sum(pool.free for pool in pools)
                    reason = "capacity" if free == 0 else "fragmentation"
                    growth_failures += 1
                    break
            for pool in pools:
                pending = pool.used.pop("@pending", 0)
                if pending:
                    pool.used[request.id] = pool.used.get(request.id, 0) + pending
        latency = total_tokens * growth_ms + prompt * recompute_ms
        latency_total += latency
        violations += latency > budget
        occupied = pinned + sum(pool.blocks - pool.pinned - pool.free for pool in pools)
        peak = max(peak, occupied)
        total_free = sum(pool.free for pool in pools)
        largest_pool = max((pool.free for pool in pools), default=0)
        frag_total += 0.0 if total_free == 0 else 1.0 - largest_pool / total_free
        samples += 1
    allocated = sum(sum(pool.used.values()) for pool in pools)
    return {
        "policy": strategy, "requests": len(workload["trace"]), "admitted": admitted,
        "rejected": rejected, "failures": failures, "preemptions": preemptions,
        "growth_failures": growth_failures,
        "allocated_blocks": allocated, "capacity_blocks": capacity, "pinned_blocks": pinned,
        "peak_utilization": peak / capacity if capacity else 0.0,
        "mean_fragmentation": frag_total / samples if samples else 0.0,
        "recomputed_tokens": recomputed, "recomputation_ms": recomputed * recompute_ms,
        "mean_latency_ms": latency_total / admitted if admitted else 0.0,
        "latency_violations": violations,
    }


def _release(request: Request, pools: list[Pool]) -> None:
    for pool_id, count in request.allocation.items():
        pool = next(pool for pool in pools if pool.id == pool_id)
        if request.id not in pool.used:
            continue
        pool.used[request.id] = pool.used[request.id] - count
        if pool.used[request.id] <= 0:
            del pool.used[request.id]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("run", "benchmark"), nargs="?", default="benchmark")
    parser.add_argument("workload", nargs="?", type=Path, default=Path(__file__).parent / "fixtures" / "synthetic.json")
    args = parser.parse_args()
    workload = json.loads(args.workload.read_text(encoding="utf-8"))
    policies = ("first_fit_lru",) if args.command == "run" else ("first_fit_lru", "best_fit_priority")
    print(json.dumps({"seed": workload.get("seed", 0), "workload": args.workload.name,
                      "results": [simulate(workload, policy) for policy in policies]}, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
