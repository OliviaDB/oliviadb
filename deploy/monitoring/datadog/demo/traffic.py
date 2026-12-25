# SPDX-License-Identifier: Apache-2.0
"""The rest of a working day, so that every part of the dashboard has something to show: an SQL
query, DL/I reads, a request that is refused, and a backup. Same environment as `agent.py`."""

from __future__ import annotations

import os
import time
import urllib.error

import psycopg
from agent import http, mcp, tracing
from opentelemetry import trace


def refused(what: str, call) -> None:
    try:
        call()
    except urllib.error.HTTPError as e:
        print(what, "->", e.code)


def main() -> None:
    provider = tracing("support-agent")
    tracer = trace.get_tracer("demo")
    sql = (
        f"host=localhost port={os.environ['OLIVIADB_SQL_PORT']} user=analyst password={os.environ['OLIVIADB_SQL_PASSWORD']} "
        f"dbname=oliviadb sslmode=verify-full sslrootcert={os.environ['OLIVIADB_CA']}"
    )
    # Twice, some seconds apart: a counter needs two samples of the Agent to show a rate.
    # A base backup, the start of point-in-time recovery: a server makes one per data directory.
    out = os.path.join(os.environ["DEMO"], "backup")
    if not os.path.exists(out):
        with tracer.start_as_current_span("nightly backup"):
            http("POST", "/v1/admin/pitr/begin", {"out": out})
    for round_ in range(2):
        with psycopg.connect(sql, autocommit=True) as connection:
            print("SQL:", connection.execute("SELECT count(*) FROM customer.customer").fetchone())
        with tracer.start_as_current_span("nightly checks"):
            http("GET", "/v1/dli/ACCTDB/ACCT?limit=5")
            refused("DL/I, unknown database", lambda: http("GET", "/v1/dli/NOSUCHDB/ACCT"))
            refused(
                "write with a read-only key",
                lambda: http("POST", "/v1/memory/remember", {"thread": "t", "text": "x", "step_id": "no"},
                             key=os.environ["OLIVIADB_READER_KEY"]),
            )
            mcp("aggregate_read", {"path": "Customer/u1"})
        if round_ == 0:
            time.sleep(30)
    provider.shutdown()


if __name__ == "__main__":
    main()
