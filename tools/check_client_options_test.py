#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of check_client_options.py: what counts as an option, and as a documented one."""

import pathlib
import tempfile

import check_client_options as c

PY = "class C:\n    def __init__(self, url, token=None, *, retries: int = 3): ...\n"
assert c.python_params(PY, "C.__init__") == ["token", "retries"]
TS = """export interface O extends Base {
  /** a: not this */
  readonly caFile?: string;
  ports?: { http: number; native: number };
  token: string | (() => string);
}"""
assert c.ts_members(TS, "O") == ["caFile", "ports", "token"]
JAVA = "static final class Builder { public Builder timeout(Duration d) {} public Client build() {} }"
assert c.java_builder(JAVA, "Builder") == ["timeout"]
assert c.java_properties("public void setCaFile(String v) {}", "") == ["ca-file"]
RUST = "impl Builder {\n    pub fn token(mut self, t: &str) -> Self { self }\n    pub fn build(self) {}\n}\n"
assert c.rust_builder(RUST, "Builder") == ["token"]
assert c.rust_fields("pub struct T {\n    pub ca_file: u8,\n}\n", "T") == ["ca_file"]

assert c.documented("url", ["oliviadb.client.url"]) and c.documented("key", ["TxnOptions.key(..)"])
assert not c.documented("url", ["base_url"]) and not c.documented("retry", ["retry_for"])

with tempfile.TemporaryDirectory() as d:
    pathlib.Path(d, "o.py").write_text(PY)
    pathlib.Path(d, "page.md").write_text("`retries` in prose\n\n| `token` | none |\n")
    c.DOCS = pathlib.Path(d)
    env = {"OLIVIADB_SDK_PYTHON": d}
    spec = {"PYTHON": [("o.py", c.python_params, "C.__init__", ["page.md"])]}
    assert c.check(env, spec) == ["PYTHON o.py C.__init__: no table row in page.md for: retries"]
    pathlib.Path(d, "page.md").write_text("| `retries=` | 3 |\n| `token` | none |\n")
    assert c.check(env, spec) == []
    spec = {"PYTHON": [("o.py", c.python_params, "Gone.__init__", ["page.md"])]}
    assert "cannot be read" in c.check(env, spec)[0]
    assert c.check({}, spec) == []  # no checkout: skipped, said loudly
print("check_client_options_test: ok")
