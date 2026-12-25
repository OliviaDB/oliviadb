# SPDX-License-Identifier: Apache-2.0
"""A request that is slow on purpose: write many documents once, then search them by a field
that no index covers, so the server reads them all. Run it after `agent.py`, with the same
environment."""

from __future__ import annotations

import os
import time

from agent import client, tracing
from opentelemetry import trace

TICKETS = int(os.environ.get("TICKETS", "50000"))


def main() -> None:
    db = client()
    for first in range(0, TICKETS, 1000):
        batch = range(first, min(first + 1000, TICKETS))
        db.state_put_many(["demo", "tickets"], [{"key": f"t{i}", "value": {"number": i}} for i in batch])
    provider = tracing("support-agent")
    with trace.get_tracer("demo").start_as_current_span("monthly report") as span:
        started = time.monotonic()
        found = db.state_search(["demo", "tickets"], filter={"number": TICKETS - 1})
        print(f"{time.monotonic() - started:.2f} s, {len(found)} found")
        print("  trace id", format(span.get_span_context().trace_id, "032x"))
    provider.shutdown()


if __name__ == "__main__":
    main()
