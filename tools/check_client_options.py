#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Every configuration option of the client libraries has a row in a table of the documentation
(OliviaDB/oliviadb#975).

    OLIVIADB_SDK_PYTHON=.. OLIVIADB_SDK_JS=.. OLIVIADB_SDK_JAVA=.. OLIVIADB_SDK_RUST=.. \\
        python3 tools/check_client_options.py

The options are read from the sources of each library's checkout: the parameters of the
constructors, the members of the option types, the methods of the builders, the fields of the
Spring properties. Each must stand in backticks in a table row of the pages named for it. A
language whose checkout is not named is SKIPPED, said loudly. A source or type that is not found
is an error: the list below has to follow the libraries. Exit status 1 on any failure.
"""

import ast
import glob
import os
import pathlib
import re
import sys

DOCS = pathlib.Path(__file__).resolve().parent.parent / "docs"


def block(text, header):
    """The text between the braces of the first declaration that matches `header`."""
    found = re.search(header, text, re.M)
    if not found:
        raise LookupError(header)
    start = text.index("{", found.end() - 1)
    depth = 0
    for i in range(start, len(text)):
        depth += {"{": 1, "}": -1}.get(text[i], 0)
        if depth == 0:
            return text[start + 1 : i]
    raise LookupError(header)


def python_params(text, where):
    """The keywords and the parameters with a default of `Class.method`."""
    cls, method = where.split(".")
    for c in ast.parse(text).body:
        if isinstance(c, ast.ClassDef) and c.name == cls:
            for f in c.body:
                if isinstance(f, (ast.FunctionDef, ast.AsyncFunctionDef)) and f.name == method:
                    args = f.args.args
                    defaulted = args[len(args) - len(f.args.defaults) :]
                    return [a.arg for a in [*defaulted, *f.args.kwonlyargs]]
    raise LookupError(where)


def ts_members(text, name):
    body = block(text, rf"^(?:export )?interface {name}\b[^{{]*\{{")
    body = re.sub(r"/\*.*?\*/|//[^\n]*", "", body, flags=re.S)
    # Members of nested object types are not options of their own.
    while True:
        body, n = re.subn(r"\{[^{}]*\}", "", body)
        if not n:
            break
    return re.findall(r"^\s*(?:readonly )?(\w+)\??\s*[:(<]", body, re.M)


def java_builder(text, cls):
    body = block(text, rf"class {cls}\b[^{{]*\{{")
    return re.findall(rf"public (?:static )?{cls}(?:<\w+>)? (\w+)\(", body)


def java_record(text, name):
    found = re.search(rf"record {name}\(([^)]*)\)", text)
    if not found:
        raise LookupError(name)
    return [part.split()[-1] for part in found[1].split(",")]


def java_properties(text, _):
    """The properties of a Spring `@ConfigurationProperties` class: its setters, as the keys."""
    names = re.findall(r"public void set([A-Z]\w*)\(", text)
    return [re.sub(r"(?<!^)(?=[A-Z])", "-", n).lower() for n in names]


def rust_builder(text, name):
    body = block(text, rf"^impl {name} \{{")
    return [n for n in re.findall(r"pub fn (\w+)(?:<[^>]*>)?\(\s*(?:mut )?self\b", body) if n != "build"]


def rust_fields(text, name):
    return re.findall(r"^\s*pub (\w+):", block(text, rf"^pub struct {name} \{{"), re.M)


PY = "oliviadb-client/src/oliviadb/"
JS = "oliviadb-client/src/"
JAVA = "oliviadb-client/src/main/java/com/oliviadb/client/"
SPRING = "dli/oliviadb-spring-boot-starter/src/main/java/com/oliviadb/spring/"
RUST = "oliviadb/src/"

# language: [(source file, how to read it, what in it, pages under docs/)]
OPTIONS = {
    "PYTHON": [
        (PY + "__init__.py", python_params, "OliviaDbClient.__init__", ["sdk2/python/connect.md"]),
        (PY + "native.py", python_params, "NativeClient.connect_tls", ["sdk2/python/connect.md"]),
        (PY + "native.py", python_params, "ReconnectingNativeClient.tls", ["sdk2/python/connect.md"]),
        (PY + "model.py", python_params, "EntityDb.run_txn", ["sdk2/python/transactions.md"]),
        (PY + "testing.py", python_params, "OliviaDbServer.__init__", ["sdk2/python/testing.md"]),
        (PY + "testing.py", python_params, "OliviaDbContainer.__init__", ["sdk2/python/testing.md"]),
    ],
    "JS": [
        (JS + "index.ts", ts_members, "ClientOptions", ["sdk2/typescript/connect.md"]),
        (JS + "native.ts", ts_members, "ConnectOptions", ["sdk2/typescript/connect.md"]),
        (JS + "native.ts", ts_members, "TlsOptions", ["sdk2/typescript/connect.md"]),
        (JS + "model.ts", ts_members, "TxnOptions", ["sdk2/typescript/transactions.md"]),
        (JS + "testing.ts", ts_members, "ServerOptions", ["sdk2/typescript/testing.md"]),
        (JS + "testing.ts", ts_members, "ContainerOptions", ["sdk2/typescript/testing.md"]),
    ],
    "JAVA": [
        (JAVA + "OliviaDbClient.java", java_builder, "Builder", ["sdk2/java/connect.md"]),
        (JAVA + "NativeClient.java", java_builder, "TlsOptions", ["sdk2/java/connect.md"]),
        (JAVA + "model/TxnOptions.java", java_builder, "TxnOptions", ["sdk2/java/transactions.md"]),
        (SPRING + "OliviaDbProperties.java", java_properties, "", ["spring.md"]),
        (SPRING + "client/OliviaDbClientProperties.java", java_properties, "", ["spring.md"]),
        (SPRING + "client/OliviaDbModelProperties.java", java_properties, "", ["spring.md", "sdk2/frameworks/spring-boot.md"]),
    ],
    "RUST": [
        (RUST + "client.rs", rust_builder, "Builder", ["sdk2/rust/connect.md"]),
        (RUST + "native.rs", rust_fields, "TlsOptions", ["sdk2/rust/connect.md"]),
        (RUST + "model/db.rs", rust_builder, "TxnOptions", ["sdk2/rust/transactions.md"]),
    ],
}


def in_tables(pages):
    """What stands in backticks in the table rows of the pages."""
    said = []
    for page in pages:
        for line in (DOCS / page).read_text(encoding="utf-8").splitlines():
            if line.lstrip().startswith("|"):
                said += re.findall(r"`([^`]+)`", line)
    return said


def documented(name, said):
    # `name`, `name(..)`, `.name(..)`, `Type.name`, `prefix.name`, `name=..`, `name: ..`
    pattern = re.compile(rf"(?:^|[.\s]){re.escape(name)}(?:$|[.(=:\s])")
    return any(pattern.search(s) for s in said)


def check(env=os.environ, options=OPTIONS):
    errors = []
    for language, entries in options.items():
        root = env.get(f"OLIVIADB_SDK_{language}")
        if not root:
            print(f"check_client_options: *** {language} SKIPPED: OLIVIADB_SDK_{language} is not set ***")
            continue
        for source, read, what, pages in entries:
            label = f"{language} {source.rsplit('/', 1)[-1]} {what}".strip()
            try:
                names = read((pathlib.Path(root) / source).read_text(encoding="utf-8"), what)
            except (OSError, LookupError, SyntaxError) as e:
                errors.append(f"{label}: cannot be read: {e!r}")
                continue
            if not names:
                errors.append(f"{label}: no option found")
            said = in_tables(pages)
            missing = [n for n in dict.fromkeys(names) if not documented(n, said)]
            if missing:
                errors.append(f"{label}: no table row in {', '.join(pages)} for: {', '.join(missing)}")
    return errors


if __name__ == "__main__":
    failures = check()
    for f in failures:
        print("FAIL", f)
    print("check_client_options:", "failed" if failures else "ok")
    sys.exit(1 if failures else 0)
