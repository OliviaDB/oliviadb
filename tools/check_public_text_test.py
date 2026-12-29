#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Tests of check_public_text.py: the sentences that were removed are found, ordinary ones are not."""
from check_public_text import findings

BAD = [
    "- [Red Hat certification](openshift-certification.md)",
    "you need a Red Hat pull secret",
    "a question for AWS Marketplace seller support",
    "No Red Hat account was created.",
    "needs accounts or clusters we do not have",
    "nothing is submitted to any marketplace",
    "**Not run on EKS**: the cluster commands",
    "asks for certified base images",
]
GOOD = [
    "the certificate must name the host; mount a certificate authority",
    "imagePullSecrets: []",
    "no account whose balance differs",
    "Tested on MicroShift with OpenShift's restricted-v2 security context and Route.",
    "a CertificateException or a handshake message naming the certification path",
    "Install LSP4IJ from the JetBrains Marketplace",
]
BAD += [
    "the executable was not tested against a server",
    "Newer versions were not tested.",
    "built and untested",
    "the wait is not checked yet",
    "the installation was\n  not tried.",
    "a systemd unit (not run in CI):",
    "These systems were not run against the server.",
    "Nothing on this page was sent to a Splunk account.",
    "We have not measured it.",
    "Test: `oliviadb-enterprise/crates/oliviadb-ha/tests/e2e_native.rs`",
    "tests (`oliviadb-ha/tests/e2e*.rs`)",
    "see `oliviadb-ha/src/node.rs`",
    "a test (`crates/no-such-crate`)",
    "(`tests/no_such_test.rs`)",
]
GOOD += [
    "the GHN was not run, and the program sees the status of its REPL",
    "OliviaDB does not check that the size field covers the key",
    "the episode text was not checked for prompt injection",
    "(`open/crates/oliviadb-server/tests/native.rs`)",
    "typed-rust/main.rs and https://crates.io/crates/oliviadb",
]
assert not findings("docs/benchmarks-trees.md", "trees over 34,000 nodes were not tested")
page = "`src/bin/no_such_tool.rs`:\n<!-- test: guide-x/src/bin/no_such_tool.rs -->\n"
assert not findings("x", page), "a file the page has the reader write"
BAD += [
    "our full-haystack row was not run on the test split.",
    "The scenarios not listed were not run",
    "not run on the test split (pilot: 0.60)",
    "the Haiku arm was not run with `--hard`",
    "`memory_bench` are built and untested; no rewrite call was made.",
]
GOOD += ["work under a key whose result is stored: `work` was not run.", "is refused with 401 and was not run, and the next call connects"]
# A published evaluation page is checked like any other page.
assert findings("docs/e2e-eval.md", "our row was not run on the test split")
for line in BAD:
    assert findings("x", line), line
for line in GOOD:
    assert not findings("x", line), line
# A newcomer is not taught a deprecated API: API 1 is reported outside the pages that document it.
API1 = [
    "from oliviadb.dsl import Db",
    "| `dsl.Db` (typed) | yes |",
    "| `dsl::Txn` | no |",
    "from oliviadb.dsl import F, Db, Patch",
    "from oliviadb.aio import AsyncDb",
    'import { Db, Path } from "@olivia-db/client/dsl";',
    "use oliviadb::dsl::{Db, Decimal};",
    "let db = oliviadb::aio::AsyncDb::new(db);",
    "oliviadb codegen bank.olv --lang python --profile app --out .",
    "oliviadb codegen bank.olv \\\n  --lang ts --out .",
    "oliviadb schema client bank.olv --lang rust --profile teller --out c",
    "import com.oliviadb.client.dsl.OtherDb;",
]
API2 = [
    "from oliviadb.v2 import Db",
    "from oliviadb.dsl import TxnClosedError",
    'import { Db2 } from "@olivia-db/client/v2";',
    "use oliviadb::v2::db::{Db, Guards};",
    "oliviadb codegen bank.olv --lang python --profile app --api 2 --out .",
    "oliviadb codegen bank.olv --lang java --profile app --out .",
    "import com.oliviadb.client.dsl.Db;",
    "import com.oliviadb.client.dsl.HttpDb;",
    "import com.oliviadb.client.dsl.V2Db;",
]
for line in API1:
    assert findings("docs/a.md", line), line
    assert not findings("docs/typed-clients.md", line), line
for line in API2:
    assert not findings("docs/a.md", line), line
print("check_public_text_test: ok")
