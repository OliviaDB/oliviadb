# SPDX-License-Identifier: Apache-2.0
"""Reads COUNT changes of Shelf from the start through one client, one transport (MODE), pausing
after the tenth for longer than a short credit timeout. Prints `c <path>` per change, then `ok`, or
`refused: <the client's error>`. Run by tools/compat_change_streams.py."""

import os
import time
from dataclasses import dataclass

from oliviadb import OliviaDbClient, OliviaDbError
from oliviadb.native import NativeClient

MODE, URL, NATIVE, CA, KEY = (os.environ.get(k, "") for k in ("MODE", "URL", "NATIVE", "CA", "KEY"))
COUNT = int(os.environ["COUNT"])


def http() -> OliviaDbClient:
    return OliviaDbClient(URL, api_key=KEY, **({"ca_file": CA} if CA else {}))


def native() -> NativeClient:
    host, port = NATIVE.rsplit(":", 1)
    if CA:
        return NativeClient.connect_tls(host, int(port), "token", KEY, ca_file=CA)
    return NativeClient.connect_tcp(host, int(port), "token", KEY)


def typed(client):  # type: ignore[no-untyped-def]
    from oliviadb import v2
    from oliviadb.dsl import F, ModelType, Path, Watchable, c_int, c_str

    @dataclass(frozen=True)
    class Node:
        label: str = ""
        count: int = 0
        id: str = ""

    class Shelves(Watchable):
        path = Path.root("Shelf")

        def watch_types(self):  # type: ignore[no-untyped-def]
            fields = {"label": F("label", c_str), "count": F("count", c_int)}
            numbered = ((1, "label", "string(40)"), (2, "count", "int32"))
            return {
                "Shelf": ModelType(
                    tpath="Shelf",
                    layout="sha256:00",
                    cls=Node,
                    numbered=numbered,
                    key={"id": F("id", c_str)},
                    twin=False,
                    fields=fields,
                    children={},
                    decl=fields,
                    writable=(),
                )
            }

    return v2.Db(client).changes(Shelves(), from_="start", buffer=4, poll=0.05)


def paths():  # type: ignore[no-untyped-def]
    if MODE == "raw-http":
        for e in http().change_stream(["Shelf"], "start"):
            yield e.data["path"]
    elif MODE == "raw-native":
        for c in native().changes(["Shelf"], "start"):
            yield c.to_json()["path"]
    else:
        for c in typed(http() if MODE == "typed-http" else native()):
            yield c.path


try:
    n = 0
    for p in paths():
        print("c", p, flush=True)
        n += 1
        if n == 10:
            time.sleep(1.5)
        if n == COUNT:
            break
    print("ok" if n == COUNT else f"ended after {n}", flush=True)
except OliviaDbError as e:  # the client's own error; anything else is a failure
    print("refused:", type(e).__name__, str(e).replace("\n", " "), flush=True)
os._exit(0)
