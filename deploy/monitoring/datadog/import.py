#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Load the dashboard and the monitors of this folder into a Datadog account.

    DD_API_KEY=... DD_APP_KEY=... DD_SITE=datadoghq.eu python3 import.py [--prefix TEXT] [--mute] [--dry-run]

The keys are read from the environment only. Each run creates new objects; the monitors notify
nobody until you add handles to their messages, and `--mute` creates them muted. `--dry-run` asks Datadog to check the monitor
definitions and creates nothing."""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import sys
import urllib.error
import urllib.request

ASSETS = pathlib.Path(__file__).resolve().parent / "oliviadb" / "assets"


def send(method: str, path: str, body: dict | None = None) -> dict:
    request = urllib.request.Request(
        f"https://api.{os.environ.get('DD_SITE', 'datadoghq.com')}{path}",
        data=None if body is None else json.dumps(body).encode(),
        method=method,
        headers={
            "DD-API-KEY": os.environ["DD_API_KEY"],
            "DD-APPLICATION-KEY": os.environ["DD_APP_KEY"],
            "Content-Type": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return json.load(response)
    except urllib.error.HTTPError as e:
        sys.exit(f"{method} {path}: {e.code} {e.read().decode(errors='replace')[:300]}")


def main() -> None:
    args = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    args.add_argument("--prefix", default="", help="put before every title and monitor name")
    args.add_argument("--mute", action="store_true", help="create the monitors muted")
    args.add_argument("--dry-run", action="store_true")
    a = args.parse_args()
    for name in ("DD_API_KEY", "DD_APP_KEY"):
        if not os.environ.get(name):
            sys.exit(f"{name} is not set")
    send("GET", "/api/v1/dashboard")  # fails here when a key is refused
    for file in sorted((ASSETS / "monitors").glob("*.json")):
        monitor = json.loads(file.read_text())["definition"]
        monitor["name"] = a.prefix + monitor["name"]
        if a.mute:
            monitor["options"]["silenced"] = {"*": None}
        if a.dry_run:
            send("POST", "/api/v1/monitor/validate", monitor)
            print("valid", file.name)
        else:
            print("monitor", send("POST", "/api/v1/monitor", monitor)["id"], monitor["name"])
    if not a.dry_run:
        dashboard = json.loads((ASSETS / "dashboards" / "overview.json").read_text())
        dashboard["title"] = a.prefix + dashboard["title"]
        print("dashboard", send("POST", "/api/v1/dashboard", dashboard)["url"])


if __name__ == "__main__":
    main()
