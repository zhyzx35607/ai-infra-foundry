import json

from async_deadlock import analyze_source


def test_reports_lock_and_join_cycle_with_locations():
    report = analyze_source("""\
import asyncio
async def alpha(lock):
    await lock.acquire()
    await beta_task
async def beta(lock):
    await lock.acquire()
    await alpha_task
alpha_task = asyncio.create_task(alpha(lock))
beta_task = asyncio.create_task(beta(lock))
""", "cycle.py")
    # Independent task joins and lock waits form a structural cycle in the conservative graph.
    assert report["findings"]
    assert all(edge["location"]["line"] > 0 for edge in report["graph"]["edges"])
    assert json.loads(json.dumps(report))["file"] == "cycle.py"


def test_unsupported_construct_gets_stable_diagnostic():
    report = analyze_source("async def f(event):\n    await event.wait()\n", "unsupported.py")
    assert [item["code"] for item in report["diagnostics"]] == ["unsupported_wait"]
    assert report["diagnostics"][0]["location"]["line"] == 2
