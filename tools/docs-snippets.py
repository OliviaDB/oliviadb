#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Run the documentation's code examples (CI's docs-snippets job; see docs/http-examples.md).

A fenced block right after a marker `<!-- test: GROUP/FILE -->` in docs/*.md, docs/runbooks/*.md and
docs/mainframe/*.md (the mainframe runbook's stages) is written to
FILE in GROUP's directory; each group is then run:

* http: a server built from this repository (`$OLIVIADB_TARGET/release/oliviadb-server`,
  default target/) with the group's schema (`shelf.olv`) and an API key for its profile;
  every `*.sh` in name order with `sh -eu` and OLIVIADB_URL, OLIVIADB_KEY,
  OLIVIADB_NATIVE_HOST, OLIVIADB_NATIVE_PORT set.
* http-quota: a fresh HTTP server with a separate schema and principal quota (limits.md).
* dli: `capi.c` built with `cc` against liboliviadb_dli and run, its output compared with
  `capi.out`, on the DBD and PSB of the guide-dli group's `lib/` (the page shows them once).
* dli-http: after dli, a second server serving the database `capi.c` wrote (a `dli` section
  with the page's `view.psb`); each `*.sh` run, its JSON lines compared with the page's `.out`
  without the members `version` and `layout`.
  The server also serves the Redis-protocol facade (`resp_listen`, OLIVIADB_RESP_PORT), for the
  facades page's `redis-cli` example (package redis-tools).
* api2, api2-rust, api2-java, api2-js, api2-python: the API 2 program of the typed clients page, on its
  own schema (api2/orders.olv); each language's gen.sh generates the code, and every program prints
  api2/main.out. SKIPPED without the SDK's checkout, as above.
* rust, java, js, python: the SDK examples, run against the same server when
  OLIVIADB_SDK_RUST / _JAVA / _JS / _PYTHON name a checkout of that SDK; otherwise SKIPPED,
  said loudly (they run against the registries' packages in the release smoke test).
* adapters: the framework adapters' examples (docs/framework-adapters.md and its pages), each file
  FRAMEWORK/NN-name.py in its own process in name order (its output compared with
  FRAMEWORK/NN-name.py.out when the page shows one), by the Python of
  OLIVIADB_ADAPTER_VENVS/FRAMEWORK (one virtual environment per framework with the PyPI package
  `oliviadb-FRAMEWORK` installed; `langchain-oliviadb` for the `langchain` one); else SKIPPED, said
  loudly. No model or other service is needed.
* adapters-js: the Node.js adapters' examples, each file NN-name.ts in its own process in name
  order (its output compared with NN-name.ts.out), with the JS SDK checkout of OLIVIADB_SDK_JS
  (the client and @olivia-db/langgraph built and linked as packages, @langchain/langgraph from npm);
  else SKIPPED, said loudly.
* guide-test-hooks: the test-hooks page, on an `oliviadb-server` built with `--features test-hooks`
  in the directory OLIVIADB_TEST_HOOKS_BIN; else SKIPPED, said loudly.
* a guide whose scripts call `docker`, or whose tests start a container: SKIPPED, said loudly,
  where `docker` is not installed; with OLIVIADB_REQUIRE_DOCKER set, that fails the run.
* start, guide-*: the Get started path and the guides, as a reader runs them: every `*.sh` in
  name order with `sh -eu` in the group's directory, with `$OLIVIADB_TARGET/release` first on
  PATH (`oliviadb`, `oliviadb-server`). The scripts start their own server (on 127.0.0.1:8443
  and 7655, or two free ports when either is taken: the pages' numbers are rewritten) and write its process id to `oliviadb.pid`; the runner stops it after the group (for
  `start`, after the app-* groups). In `start`, a script that runs `python3` (the native client's
  first call) needs OLIVIADB_SDK_PYTHON, else that script is SKIPPED, said loudly, and the
  others run. A guide whose scripts run Python needs OLIVIADB_SDK_PYTHON
  (the Python client on PYTHONPATH), one with `*.ts` programs OLIVIADB_SDK_JS (the client as
  @olivia-db/client, the programs type-checked with `tsc --strict`, run by Node), else it is
  SKIPPED, said loudly. guide-dli (the DL/I start page) and guide-mainframe (the mainframe
  runbook, whose rehearsal builds a COBOL program) also get OLIVIADB_HOME: a directory laid
  out as a release archive (the binaries, liboliviadb_dli and oliviadb_dli.h side by side), and
  needs GnuCOBOL (`cobc`).
  guide-spring (the Spring Boot page) builds a Maven application on the Java SDK: it needs
  OLIVIADB_SDK_JAVA (the checkout's Spring modules are installed into the local Maven repository,
  OLIVIADB_VERSION is their version) and liboliviadb_dli_jni in the target directory, else it is
  SKIPPED, said loudly.
  guide-sql (the SQL projection page) starts `oliviadb-sql-server` and needs `psql` (package
  postgresql-client). guide-compare (the comparison page) starts a server with an `sql` section
  and needs `psql` too.
* app-rust, app-java, app-js, app-python: the Get started application in each language, on the
  typed code the `start` group's 08-typed.sh generated, built and run as the typed-* groups
  (below) against the server the `start` group left running.
* typed-rust, typed-java, typed-js, typed-python: the typed clients page. The schema the `start`
  server serves (its `bank.olv`) is copied in, the group's `gen.sh` generates the code from it
  (`oliviadb` of the target directory), and the program is built on it and the SDK checkout of
  OLIVIADB_SDK_* (else SKIPPED, said loudly) and run against that server: Rust with the crate as a
  path dependency, TypeScript type-checked with the SDK workspace's `tsc --strict` and run by
  Node, Python on PYTHONPATH, Java compiled with javac.
* guide-models: as the guides, with tools/models-mock.py listening on 127.0.0.1:4000 and :11434
  in place of the LiteLLM proxy and Ollama the page configures (the APIs' shape only).
* testing-embedded: the testing page's Rust example of `oliviadb-embedded`, built as a test of a
  small crate whose dev-dependency is this checkout's crate (`cargo test`, in `$OLIVIADB_TARGET`).
  The ephemeral server's example is the group guide-testing (scripts, as the guides).
* embedded-database: the embedded database page's examples in Rust (as testing-embedded) and C
  (built with `cc` against liboliviadb_embedded_ffi and run), and in Python, Java and JavaScript
  when OLIVIADB_SDK_PYTHON, _JAVA and _JS name checkouts of those SDKs (else SKIPPED, said loudly).
* schema-*: the schema language's examples (concepts.md, schema-language.md). Every `*.olv` is
  checked with `oliviadb schema check`, and with `oliviadb profile check` when it declares a
  profile; both must pass. A `NAME.bad.olv` is an example the page shows as invalid: one of the
  two checks must fail, and its output must contain every line of the page's `NAME.bad.err`.
  Then every `*.sh` runs in name order with `sh -eu`, `oliviadb` of the target directory first
  on PATH, its output compared with the page's `.out` when there is one.
* dli-rust, dli-java, dli-python: the DL/I bindings' examples, on liboliviadb_dli
  (liboliviadb_dli_jni) of the target directory and the dli group's `lib/`, with the binding of
  the OLIVIADB_SDK_RUST / _JAVA / _PYTHON checkout (else SKIPPED, said loudly); the output compared with `capi.out`: the same
  calls as `capi.c`.

Exit status 0 only when every group that ran passed. `--only GROUP` runs one group.

Before any group, every shell block of the pages, runbooks, skills and deploy scripts is read: an
`oliviadb` command must not be piped into another one. A pipeline's status is its last command's,
so under `sh -eu` a failed `oliviadb restore ... | tail -1` passes. Write the output to a file.
"""

import atexit
import json
import os
import pathlib
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
MARK = re.compile(r"^<!-- test: ([\w.-]+)/([\w./\[\]-]+) -->\s*$")


# Which page each example is on, and which groups had their examples run.
PAGES = {}
RAN = set()


def blocks():
    out = {}
    PAGES.clear()
    # Every page of docs/, in whatever directory: a list of directories would leave a new one out
    # without a word.
    for md in sorted((ROOT / "docs").rglob("*.md")):
        lines = md.read_text().splitlines()
        i = 0
        while i < len(lines):
            m = MARK.match(lines[i].strip())
            if m:
                # Markers and blocks may be indented (inside content tabs): the block's text is
                # taken without the fence's indentation.
                j = i + 1
                ind = len(lines[j]) - len(lines[j].lstrip()) if j < len(lines) else 0
                if j >= len(lines) or not lines[j].lstrip().startswith("```"):
                    sys.exit(f"{md.name}:{i + 1}: a test marker not followed by a fenced block")
                k = j + 1
                while k < len(lines) and not lines[k].lstrip().startswith("```"):
                    k += 1
                out.setdefault(m.group(1), {})[m.group(2)] = "\n".join(x[ind:] for x in lines[j + 1 : k]) + "\n"
                PAGES[m.group(1), m.group(2)] = md.relative_to(ROOT).as_posix()
                i = k
            i += 1
    return out


# `oliviadb...` where the shell takes a command name, and a pipe further on the same logical line.
PIPED = re.compile(r'''(?:^\s*|[;&|(!]\s*|\b(?:if|then|do|else|while)\s+)(?:[A-Z_][A-Z0-9_]*=\S*\s+)*'''
                   r'''["']?(?:\$\{?\w+\}?/)?oliviadb(?:-server|-sql-server|-mcp|-cobc|-dlipp|-dlirun)?["']?'''
                   r'''\s(?:[^|#]|\|\|)*?\s\|\s''')


def swallowed(root):
    """`file:line: command` for every oliviadb command whose exit status a pipe hides."""
    found = []
    pages = [root / "README.md"]
    for d, pattern in (("docs", "**/*.md"), ("skills", "**/*.md"), ("deploy", "**/*.sh"),
                       ("deploy", "**/*.yaml"), ("deploy", "**/*.md")):
        pages += sorted((root / d).glob(pattern))
    for p in pages:
        script, inside, buf, start = p.suffix != ".md", False, "", 0
        for n, line in enumerate(p.read_text(errors="replace").splitlines(), 1):
            if p.suffix == ".md" and line.lstrip().startswith("```"):
                inside = not inside and line.lstrip()[3:].strip() in ("sh", "bash", "shell")
                buf = ""
                continue
            if not (script or inside):
                continue
            start = start if buf else n
            if line.rstrip().endswith(("\\", " |")):
                buf += line.rstrip().rstrip("\\") + " "
                continue
            command, buf = buf + line, ""
            if PIPED.search(command):
                found.append(f"{p.relative_to(root)}:{start}: {command.strip()}")
    return found


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


DOC_PORTS = (8443, 7655)
# The ports the scripted groups' servers listen on: the pages' 8443 and 7655, or free ones when
# either is taken (another server, a second run at the same time); see retarget().
PORTS = DOC_PORTS


def port_free(p):
    s = socket.socket()
    try:
        s.bind(("127.0.0.1", p))
        return True
    except OSError:
        return False
    finally:
        s.close()


def pick_ports():
    """The pages' ports when both are free, else two free ones (OliviaDB/oliviadb#290)."""
    if all(port_free(p) for p in DOC_PORTS):
        return DOC_PORTS
    return (free_port(), free_port())


def retarget(text, ports):
    """The pages hard-code 8443 and 7655 for the reader; a run on busy ports writes its own."""
    if ports == DOC_PORTS:
        return text
    return text.replace(str(DOC_PORTS[0]), str(ports[0])).replace(str(DOC_PORTS[1]), str(ports[1]))


def scripted_group(g):
    return g == "start" or g.startswith(("guide-", "app-", "typed-"))


def run(cmd, **kw):
    print("$", " ".join(str(c) for c in cmd), flush=True)
    return subprocess.run(cmd, check=True, **kw)


def same_output(got, want):
    norm = lambda t: [line.rstrip() for line in t.strip("\n").splitlines()]  # noqa: E731
    return norm(got) == norm(want)


def certs(d):
    """A test CA (ca.pem) and the server certificate it signed for localhost (server.pem,
    server.key): HTTP and the native protocol are served over TLS, as the image does."""
    sh = lambda *a: subprocess.run(a, check=True, capture_output=True)  # noqa: E731
    sh("openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-pkeyopt", "ec_param_enc:named_curve", "-nodes", "-days", "2",
       "-subj", "/CN=docs test CA", "-addext", "basicConstraints=critical,CA:TRUE",
       "-addext", "keyUsage=critical,keyCertSign", "-keyout", str(d / "ca.key"), "-out", str(d / "ca.pem"))
    sh("openssl", "req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-pkeyopt", "ec_param_enc:named_curve", "-nodes", "-subj", "/CN=localhost",
       "-keyout", str(d / "server.key"), "-out", str(d / "server.csr"))
    (d / "server.ext").write_text(
        "basicConstraints=critical,CA:FALSE\nsubjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\n"
        "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n"
    )
    sh("openssl", "x509", "-req", "-in", str(d / "server.csr"), "-CA", str(d / "ca.pem"), "-CAkey", str(d / "ca.key"),
       "-CAcreateserial", "-days", "2", "-extfile", str(d / "server.ext"), "-out", str(d / "server.pem"))
    # Java's HTTP client trusts through a trust store.
    sh("keytool", "-importcert", "-noprompt", "-alias", "docs", "-file", str(d / "ca.pem"),
       "-keystore", str(d / "trust.jks"), "-storepass", "changeit")


class Server:
    def __init__(self, target, schema_text, work, name="server", extra="", resp=False):
        import hashlib

        self.dir = work / name
        self.dir.mkdir()
        certs(self.dir)
        if schema_text:
            (self.dir / "shelf.olv").write_text(schema_text)
        self.port, self.nport = free_port(), free_port()
        # The Redis-protocol facade (docs/facades.md), for the http group's redis-cli example.
        self.rport = free_port() if resp else None
        if resp:
            extra += ', "resp_listen": "127.0.0.1:%d"' % self.rport
        self.key = "docs-key"
        self.admin_key = "docs-operator-key-0123456789"  # gitleaks:allow (a test key)
        keys = [
            {"sha256": hashlib.sha256(label.encode()).hexdigest(), "tenant": "docs", "principal": principal, "profiles": profiles}
            for label, principal, profiles in [(self.key, "app", ["read", "memory"]), (self.admin_key, "operator", ["admin"])]
        ]
        (self.dir / "config.json").write_text(
            (
                '{"listen": "127.0.0.1:%d", "dir": "data",' + (' "schema": "shelf.olv",' if schema_text else "")
                + ' "native_listen": "127.0.0.1:%d", "tls": {"cert": "server.pem", "key": "server.key"},'
                ' "api_keys": %s%s}'
            )
            % (self.port, self.nport, json.dumps(keys), extra)
        )
        self.target = target
        self.start()

    def start(self):
        self.log = open(self.dir / "server.log", "w")
        self.proc = subprocess.Popen(
            [str(self.target / "release" / "oliviadb-server"), "--config", "config.json"],
            cwd=self.dir,
            stderr=self.log,
        )
        url = f"https://localhost:{self.port}/healthz"
        import ssl

        ctx = ssl.create_default_context(cafile=str(self.dir / "ca.pem"))
        for _ in range(600):
            try:
                urllib.request.urlopen(url, timeout=1, context=ctx)
                return
            except OSError:
                if self.proc.poll() is not None:
                    break
                time.sleep(0.1)
        sys.exit("docs-snippets: the server did not start:\n" + (self.dir / "server.log").read_text())

    def env(self):
        e = client_env(f"https://localhost:{self.port}", self.key, self.dir / "ca.pem", self.nport, self.dir / "trust.jks")
        e["OLIVIADB_ADMIN_KEY"] = self.admin_key
        if self.rport:
            e["OLIVIADB_RESP_PORT"] = str(self.rport)
        return e

    def stop(self):
        self.proc.terminate()
        self.proc.wait()

    def restart(self):
        """The same server, ports and keys on an empty database."""
        self.stop()
        shutil.rmtree(self.dir / "data", ignore_errors=True)
        self.start()


def client_env(url, key, ca, nport, trust):
    """The variables the examples read: the server, its key, its CA file for every client."""
    e = dict(os.environ)
    ca = str(ca)
    e.update(
        OLIVIADB_URL=url,
        OLIVIADB_KEY=key,
        OLIVIADB_NATIVE_HOST="localhost",
        OLIVIADB_NATIVE_PORT=str(nport),
        # The examples' CA file; curl, Python and Node trust it through their variables, as the
        # step 2 page's oliviadb.env sets them. Java trusts it only as a page says (run.sh: a
        # trust store), never through a variable injected here.
        OLIVIADB_CA_FILE=ca,
        CURL_CA_BUNDLE=ca,
        SSL_CERT_FILE=ca,
        NODE_EXTRA_CA_CERTS=ca,
    )
    return e


class ScriptServer:
    """The server a `start` or guide group's scripts started (oliviadb.pid in its directory;
    api-key and server.pem beside it, as the pages write them)."""

    def __init__(self, d):
        self.d = d

    def env(self):
        trust = self.d / "trust.jks"
        if not trust.exists():
            subprocess.run(["keytool", "-importcert", "-noprompt", "-alias", "docs", "-file", str(self.d / "server.pem"),
                            "-keystore", str(trust), "-storepass", "changeit"], check=True, capture_output=True)
        return client_env(f"https://localhost:{PORTS[0]}", (self.d / "api-key").read_text().strip(), self.d / "server.pem", PORTS[1], trust)

    def stop(self):
        pid = self.d / "oliviadb.pid"
        if pid.exists():
            n = int(pid.read_text().strip())
            try:
                os.kill(n, 15)
            except ProcessLookupError:
                return
            # Wait until the process is gone (the next group binds the same ports).
            for _ in range(600):
                try:
                    os.kill(n, 0)
                except ProcessLookupError:
                    return
                time.sleep(0.1)
            sys.exit(f"docs-snippets: the server of {self.d.name} did not stop")


def needs_docker(files):
    """Whether a group's scripts call `docker`, or its tests start a container (Testcontainers)."""
    return any(f.endswith(".sh") and re.search(r"(?m)^[^#\n]*(?<![\w./-])docker\s", t) or "new OliviaDbContainer(" in t
               for f, t in files.items())


# Scripts of a group that ran without them (see group_script), for the summary.
SKIPPED_SCRIPTS = []


def group_script(name, files, d, target):
    """Run a group's scripts as a reader would, in order; the server they start is left running
    (the caller stops it)."""
    if not any(f.endswith(".sh") for f in files):
        sys.exit(f"docs-snippets: group {name} has no script: none of its examples runs")
    if needs_docker(files) and not shutil.which("docker"):
        # A run that must be complete (public CI) says so; elsewhere, a host without Docker.
        if os.environ.get("OLIVIADB_REQUIRE_DOCKER"):
            sys.exit(f"docs-snippets: {name} needs docker, which is not installed, and OLIVIADB_REQUIRE_DOCKER is set")
        print(f"docs-snippets: *** {name} SKIPPED: its examples need docker, which is not installed ***")
        return False
    env = dict(os.environ)
    env["PATH"] = f"{target / 'release'}{os.pathsep}{env['PATH']}"
    py = os.environ.get("OLIVIADB_SDK_PYTHON")
    if py:
        env["PYTHONPATH"] = str(pathlib.Path(py).resolve() / "oliviadb-client/src")
    if name == "guide-test-hooks":
        # The release build has no test hooks: a server built with `--features test-hooks`.
        hooks = os.environ.get("OLIVIADB_TEST_HOOKS_BIN")
        if not hooks:
            print(f"docs-snippets: *** {d.name} SKIPPED: OLIVIADB_TEST_HOOKS_BIN is not set ***")
            return False
        env["PATH"] = f"{pathlib.Path(hooks).resolve()}{os.pathsep}{env['PATH']}"
    if name in ("guide-dli", "guide-mainframe"):
        # The release archive's layout: binaries, library and header in one directory.
        if not shutil.which("cobc"):
            sys.exit(f"docs-snippets: {name} needs GnuCOBOL (cobc), which is not installed")
        home = d / "oliviadb-home"
        home.mkdir()
        for f in (target / "release").iterdir():
            if f.name in ("oliviadb", "oliviadb-server") or f.name.startswith("liboliviadb_dli."):
                (home / f.name).symlink_to(f)
        (home / "oliviadb_dli.h").symlink_to(ROOT / "open/crates/oliviadb-dli-ffi/include/oliviadb_dli.h")
        env["OLIVIADB_HOME"] = str(home)
    if name in ("guide-sql", "guide-compare") and not shutil.which("psql"):
        sys.exit(f"docs-snippets: {name} needs psql (package postgresql-client), which is not installed")
    if name != "start" and any(f.endswith(".py") for f in files) and not py:
        print(f"docs-snippets: *** {name} SKIPPED: its scripts run Python on the client, OLIVIADB_SDK_PYTHON is not set ***")
        return False
    if "pom.xml" in files:
        # A Maven application on the Java SDK (guide-spring): the SDK checkout's Spring modules (and the framework adapters the page names)
        # installed into the local Maven repository at the SDK's version, which the page's build
        # takes from OLIVIADB_VERSION (the release smoke test sets the release instead, and
        # resolves the artifacts from Maven Central). The DL/I library of the target directory
        # stands in for the one the released jar carries.
        java = os.environ.get("OLIVIADB_SDK_JAVA")
        if not java:
            print(f"docs-snippets: *** {name} SKIPPED: its scripts build a Maven application, OLIVIADB_SDK_JAVA is not set ***")
            return False
        sdk = pathlib.Path(java).resolve()
        # maven.test.skip: the SDK's tests are not part of the install a reader's build takes from.
        run(["mvn", "-B", "-q", "-f", str(sdk / "pom.xml"), "-Dmaven.test.skip=true", "-pl",
             ",".join(["dli/oliviadb-spring-boot-starter", "dli/spring-data-oliviadb", "oliviadb-maven-plugin",
                       "oliviadb-testcontainers"]
                      + [m for m in ("oliviadb-flyway", "oliviadb-liquibase", "oliviadb-otel")
                         if f"<artifactId>{m}</artifactId>" in files["pom.xml"]]
                      + [f"adapters/{a}" for a in ("langchain4j", "spring-ai")
                         if f"<artifactId>oliviadb-{a}</artifactId>" in files["pom.xml"]]),
             "-am", "install"])
        version = run(["mvn", "-B", "-q", "-f", str(sdk / "pom.xml"), "-N", "help:evaluate",
                       "-Dexpression=project.version", "-DforceStdout"], stdout=subprocess.PIPE, text=True).stdout.strip()
        env["OLIVIADB_VERSION"] = version
        if "oliviadb-dli" in files["pom.xml"]:
            lib = next((p for p in (target / "release").glob("*oliviadb_dli_jni.*") if p.suffix in (".so", ".dylib", ".dll")), None)
            if lib is None:
                sys.exit(f"docs-snippets: {name} needs liboliviadb_dli_jni in {target / 'release'} (cargo build -p oliviadb-dli-jni)")
            env["OLIVIADB_JNI_LIB"] = str(lib)
    if "Cargo.toml" in files:
        # A Rust application: its dependency on the released crate is taken from the checkout instead.
        rust = os.environ.get("OLIVIADB_SDK_RUST")
        if not rust:
            print(f"docs-snippets: *** {name} SKIPPED: its scripts build a Rust application, OLIVIADB_SDK_RUST is not set ***")
            return False
        crate = pathlib.Path(rust).resolve() / "oliviadb"
        text, n = re.subn(r'(?m)^oliviadb = \{ version = "[^"]+"', f'oliviadb = {{ path = "{crate}"',
                          (d / "Cargo.toml").read_text())
        if n != 1:
            sys.exit(f"docs-snippets: {name}: Cargo.toml needs one line `oliviadb = {{ version = \"..\" .. }}`")
        (d / "Cargo.toml").write_text(text)
    if name.startswith("guide-") and "requirements.txt" in files:
        # A framework guide: its packages in a virtual environment of its own, as a reader installs
        # them; the client itself is the checkout on PYTHONPATH.
        venv = d / "venv"
        run([sys.executable, "-m", "venv", str(venv)])
        run([str(venv / "bin/pip"), "install", "-q", "-r", str(d / "requirements.txt")])
        env["PATH"] = f"{venv / 'bin'}{os.pathsep}{env['PATH']}"
    ts = sorted(f for f in files if f.endswith(".ts"))
    if "packages.txt" in files:
        # A framework guide's npm packages, before the client is linked: an install prunes what
        # it did not install.
        (d / "package.json").write_text('{"type": "module", "private": true}\n')
        run(["npm", "install", "--no-audit", "--no-fund", *files["packages.txt"].split()], cwd=d)
    if ts:
        # TypeScript programs: the JS SDK checkout as @olivia-db/client, type-checked with its
        # `tsc --strict`, then run by Node (which strips the types) from the scripts.
        js = os.environ.get("OLIVIADB_SDK_JS")
        if not js:
            print(f"docs-snippets: *** {name} SKIPPED: its scripts run TypeScript, OLIVIADB_SDK_JS is not set ***")
            return False
        sdk = pathlib.Path(js).resolve()
        run(["npm", "run", "-s", "build", "--workspace", "oliviadb-client"], cwd=sdk)
        nm = d / "node_modules/@olivia-db"
        nm.mkdir(parents=True, exist_ok=True)
        if "next@" in files.get("packages.txt", ""):
            # A copy, as an install makes it: Turbopack does not follow a link out of the project.
            shutil.copytree(sdk / "oliviadb-client", nm / "client", ignore=shutil.ignore_patterns("node_modules"))
        else:
            (nm / "client").symlink_to(sdk / "oliviadb-client")
        # The package's commands (`npx oliviadb-schema`), as `npm install` links them.
        bins = d / "node_modules/.bin"
        bins.mkdir(exist_ok=True)
        for cmd, file in json.loads((sdk / "oliviadb-client/package.json").read_text()).get("bin", {}).items():
            (sdk / "oliviadb-client" / file).chmod(0o755)
            (bins / cmd).symlink_to(sdk / "oliviadb-client" / file)
        if "packages.txt" not in files:
            (d / "package.json").write_text('{"type": "module", "private": true}\n')
        # A page with its own tsconfig.json compiles in its scripts (decorators need that).
        if "tsconfig.json" not in files:
            (d / "tsconfig.json").write_text(json.dumps({"compilerOptions": {
                "strict": True, "noEmit": True, "target": "es2022", "module": "nodenext", "moduleResolution": "nodenext",
                "lib": ["es2022"], "allowImportingTsExtensions": True, "verbatimModuleSyntax": True,
                "erasableSyntaxOnly": True, "skipLibCheck": True, "types": ["node"],
                "typeRoots": [str(d / "node_modules/@types"), str(sdk / "node_modules/@types")]}, "files": ts}))
            run([str(sdk / "node_modules/.bin/tsc"), "-p", "tsconfig.json"], cwd=d)
    if "pom.xml" in files and env.get("OLIVIADB_VERSION"):
        # The pages' mvn commands are the reader's; the version under test reaches them here
        # (MAVEN_ARGS, Maven 3.9 or later).
        env["MAVEN_ARGS"] = f"{env.get('MAVEN_ARGS', '')} -Doliviadb.version={env['OLIVIADB_VERSION']}".strip()
    for f in sorted(x for x in files if x.endswith(".sh")):
        if name == "start" and not py and "python3 " in files[f]:
            # The Get started path's native client steps run on the Python client's checkout;
            # without it they are skipped (said loudly) and the rest of the path still runs.
            print(f"docs-snippets: *** {name}/{f} SKIPPED: it runs the Python client, OLIVIADB_SDK_PYTHON is not set ***")
            SKIPPED_SCRIPTS.append(f"{name}/{f}")
            continue
        r = subprocess.run(["sh", "-eu", f], cwd=d, env=env, capture_output=True, text=True)
        if r.returncode != 0:
            log = (d / "server.log").read_text() if (d / "server.log").exists() else ""
            ScriptServer(d).stop()
            sys.exit(f"docs-snippets: {name}/{f} failed ({r.returncode}):\n{r.stdout}\n{r.stderr}\nserver log:\n{log}")
        want = files.get(f[:-3] + ".out")
        if want is not None and not same_output(r.stdout, want):
            ScriptServer(d).stop()
            sys.exit(f"docs-snippets: {name}/{f} printed\n{r.stdout}\nthe page says\n{want}")
        print(f"docs-snippets: {name}/{f} passed")
    return True


# Where the models page's services listen: a LiteLLM proxy (its default port, Titan Text
# Embeddings V2's 1024 dimensions) and Ollama (nomic-embed-text's 768).
MOCK_PORTS = {4000: 1024, 11434: 768}


def models_mock(d):
    """tools/models-mock.py on the ports of the services the models page uses, standing in for
    them (it has their APIs' shape, not a language model); ready when both accept."""
    for p in MOCK_PORTS:
        with socket.socket() as s:
            if s.connect_ex(("127.0.0.1", p)) == 0:
                sys.exit(f"docs-snippets: port {p} is in use; guide-models runs a stand-in for its service there")
    log = open(d / "models-mock.log", "w")
    proc = subprocess.Popen([sys.executable, "-I", str(ROOT / "tools/models-mock.py"), *(f"{p}={d}" for p, d in MOCK_PORTS.items())], stderr=log)
    deadline = time.time() + 30
    while True:
        up = 0
        for p in MOCK_PORTS:
            with socket.socket() as s:
                up += s.connect_ex(("127.0.0.1", p)) == 0
        if up == len(MOCK_PORTS):
            return proc
        if proc.poll() is not None or time.time() > deadline:
            proc.kill()
            sys.exit(f"docs-snippets: the models mock did not start: {(d / 'models-mock.log').read_text()}")
        time.sleep(0.1)


def group_http(files, d, server):
    if any("redis-cli" in files[f] for f in files if f.endswith(".sh")) and not shutil.which("redis-cli"):
        sys.exit("docs-snippets: the http group's facade example needs redis-cli (package redis-tools), which is not installed")
    for name in sorted(f for f in files if f.endswith(".sh")):
        run(["sh", "-eu", name], cwd=d, env=server.env(), stdout=subprocess.DEVNULL)
        print(f"docs-snippets: {d.name}/{name} passed")


def group_dli(files, d, target):
    inc = ROOT / "open/crates/oliviadb-dli-ffi/include"
    lib = target / "release"
    env = dict(os.environ)
    env["LD_LIBRARY_PATH"] = env["DYLD_LIBRARY_PATH"] = str(lib)
    run(["cc", "-o", "capi", "capi.c", f"-I{inc}", f"-L{lib}", "-loliviadb_dli"], cwd=d)
    got = run(["./capi", "db-c", "lib"], cwd=d, env=env, capture_output=True, text=True).stdout
    if not same_output(got, files["capi.out"]):
        sys.exit(f"docs-snippets: dli/capi printed\n{got}\nthe page says\n{files['capi.out']}")
    print("docs-snippets: dli/capi.c passed")
    run(["cc", "-o", "waiting", "waiting.c", f"-I{inc}", f"-L{lib}", "-loliviadb_dli"], cwd=d)
    got = run(["./waiting", "db-waiting"], cwd=d, env=env, capture_output=True, text=True).stdout
    if not same_output(got, files["waiting.out"]):
        sys.exit(f"docs-snippets: dli/waiting printed\n{got}\nthe page says\n{files['waiting.out']}")
    print("docs-snippets: dli/waiting.c passed")


def without(v, keys):
    """A JSON value with the members named `keys` left out, at every level."""
    if isinstance(v, dict):
        return {k: without(x, keys) for k, x in v.items() if k not in keys}
    if isinstance(v, list):
        return [without(x, keys) for x in v]
    return v


def group_dli_http(files, d, target, work, dli_dir):
    """A server on the store the dli group's C example wrote: the curl examples' answers, each a
    JSON line, as the page shows them (without `version` and `layout`, which vary)."""
    view = dli_dir / "view.psb"
    view.write_text(files["view.psb"])
    extra = ', "dli": {"store": "%s", "library": "%s", "runtime": "ascii-le", "views": {"app": "%s"}}' % (
        dli_dir / "db-c", dli_dir / "lib", view)
    server = Server(target, "", work, "dli-server", extra)
    try:
        for name in sorted(f for f in files if f.endswith(".sh")):
            got = run(["sh", "-eu", str(d / name)], env=server.env(), capture_output=True, text=True).stdout
            want = files[name[:-3] + ".out"]
            g = [without(json.loads(x), {"version", "layout"}) for x in got.splitlines() if x.strip()]
            w = [json.loads(x) for x in want.splitlines() if x.strip()]
            if g != w:
                sys.exit(f"docs-snippets: dli-http/{name} printed\n{got}\nthe page says\n{want}")
            print(f"docs-snippets: dli-http/{name} passed")
    finally:
        server.stop()


def group_adapters(files, d, server):
    """The framework adapters' examples (docs/framework-adapters.md and its pages): files named
    FRAMEWORK/NN-name.py, run in name order, each in its own process (a later file resumes what an
    earlier one saved), by the Python of OLIVIADB_ADAPTER_VENVS/FRAMEWORK (one virtual environment
    per framework, each with `pip install oliviadb-FRAMEWORK`: the adapters' framework
    requirements conflict, so they cannot share one)."""
    venvs = os.environ.get("OLIVIADB_ADAPTER_VENVS")
    if not venvs:
        print(
            "docs-snippets: *** adapters SKIPPED: OLIVIADB_ADAPTER_VENVS is not set (a directory with one virtual "
            "environment per framework: langgraph, langchain, crewai, llamaindex, google-adk, openai-agents, agent-framework, "
            "each with its oliviadb-FRAMEWORK package installed) ***"
        )
        return False
    env = server.env()
    for f in sorted(files):
        if f.endswith(".out"):
            continue
        fw = f.split("/")[0]
        py = pathlib.Path(venvs) / fw / "bin" / "python"
        if not py.exists():
            sys.exit(f"docs-snippets: adapters/{f} needs the virtual environment {py.parent.parent}")
        r = subprocess.run([str(py), "-I", f], cwd=d, env={**env, "PYTHONPATH": ""}, capture_output=True, text=True)
        if r.returncode:
            sys.exit(f"docs-snippets: adapters/{f} failed ({r.returncode}):\n{r.stdout}\n{r.stderr}")
        want = files.get(f + ".out")
        if want is not None and not same_output(r.stdout, want):
            sys.exit(f"docs-snippets: adapters/{f} printed\n{r.stdout}\nthe page says\n{want}")
        print(f"docs-snippets: adapters/{f} passed")
    return True


LANGGRAPH_JS = "1.8.1"  # @langchain/langgraph the Node.js adapter pages' examples run against


def group_adapters_js(files, d, server):
    """The Node.js adapters' examples (docs/framework-adapters/langgraph.md, ai-sdk.md, mastra.md): NN-name.ts run by Node
    in name order, each in its own process, against the JS SDK checkout's built packages."""
    js = os.environ.get("OLIVIADB_SDK_JS")
    if not js:
        print("docs-snippets: *** adapters-js SKIPPED: OLIVIADB_SDK_JS is not set (the Node.js adapters' examples) ***")
        return False
    sdk = pathlib.Path(js).resolve()
    run(["npm", "run", "-s", "build", "--workspace", "oliviadb-client", "--workspace", "adapters/langgraph",
         "--workspace", "adapters/ai-sdk", "--workspace", "adapters/mastra"], cwd=sdk)
    (d / "package.json").write_text('{"type": "module", "private": true}\n')
    run(["npm", "install", "--no-audit", "--no-fund", f"@langchain/langgraph@{LANGGRAPH_JS}"], cwd=d)
    nm = d / "node_modules/@olivia-db"  # after the install, which prunes what it did not install
    nm.mkdir(parents=True, exist_ok=True)
    (nm / "client").symlink_to(sdk / "oliviadb-client")
    for name in ("langgraph", "ai-sdk", "mastra"):
        (nm / name).symlink_to(sdk / "adapters" / name)
    for peer in ("ai", "@mastra/core", "@mastra/memory"):  # the checkout's own copies (npm ci)
        (d / "node_modules" / peer).parent.mkdir(exist_ok=True)
        if not (d / "node_modules" / peer).exists():
            (d / "node_modules" / peer).symlink_to(sdk / "node_modules" / peer)
    env = server.env()
    for f in sorted(files):
        if f.endswith(".out"):
            continue
        r = subprocess.run(["node", f], cwd=d, env=env, capture_output=True, text=True)
        if r.returncode:
            sys.exit(f"docs-snippets: adapters-js/{f} failed ({r.returncode}):\n{r.stdout}\n{r.stderr}")
        want = files.get(f + ".out")
        if want is not None and not same_output(r.stdout, want):
            sys.exit(f"docs-snippets: adapters-js/{f} printed\n{r.stdout}\nthe page says\n{want}")
        print(f"docs-snippets: adapters-js/{f} passed")
    return True


def group_sdk(lang, files, d, server):
    sdk = os.environ.get(f"OLIVIADB_SDK_{lang.upper()}")
    if not sdk:
        print(
            f"docs-snippets: *** {lang} SKIPPED: OLIVIADB_SDK_{lang.upper()} is not set (the {lang} examples "
            "run against a checkout of that SDK here, and against the registry's package in the release smoke test) ***"
        )
        return False
    sdk = pathlib.Path(sdk).resolve()
    env = server.env()
    if lang == "rust":
        (d / "src").mkdir(exist_ok=True)
        shutil.copy(d / "main.rs", d / "src/main.rs")
        (d / "Cargo.toml").write_text(
            '[package]\nname = "docs-example"\nversion = "0.0.0"\nedition = "2021"\npublish = false\n\n'
            f'[dependencies]\noliviadb = {{ path = "{sdk}/oliviadb" }}\nserde_json = "1"\n\n[workspace]\n'
        )
        run(["cargo", "build", "-q"], cwd=d)  # fetching crates: not with the test CA only
        run(["cargo", "run", "-q"], cwd=d, env=env)
        if "v2.rs" in files:  # the 0.6 facade's pieces (docs/migration-0.6.md): no server needed
            (d / "src/bin").mkdir(exist_ok=True)
            shutil.copy(d / "v2.rs", d / "src/bin/v2.rs")
            run(["cargo", "run", "-q", "--bin", "v2"], cwd=d, env=env)
    elif lang == "python":
        env["PYTHONPATH"] = str(sdk / "oliviadb-client/src")
        run([sys.executable, "main.py"], cwd=d, env=env)
        if "v2.py" in files:
            run([sys.executable, "v2.py"], cwd=d, env=env)
    elif lang == "js":
        run(["npm", "run", "-s", "build", "--workspace", "oliviadb-client"], cwd=sdk)
        nm = d / "node_modules/@olivia-db"
        nm.mkdir(parents=True, exist_ok=True)
        (nm / "client").symlink_to(sdk / "oliviadb-client")
        run(["node", "main.mjs"], cwd=d, env=env)
        if "v2.mjs" in files:
            run(["node", "v2.mjs"], cwd=d, env=env)
    elif lang == "java":
        pom = sdk / "oliviadb-client/pom.xml"
        run(["mvn", "-B", "-q", "-f", str(pom), "-DskipTests", "package"])
        cp_file = d / "cp.txt"
        run(["mvn", "-B", "-q", "-f", str(pom), "dependency:build-classpath", f"-Dmdep.outputFile={cp_file}"])
        jar = primary_jar(sdk / "oliviadb-client/target", "oliviadb-client")
        cp = f"{jar}{os.pathsep}{cp_file.read_text().strip()}"
        run(["javac", "--release", "17", "-d", "classes", "-cp", cp, "Main.java"], cwd=d)
        java_run(files, d, env, cp)
        if "V2.java" in files:
            run(["javac", "--release", "17", "-d", "classes", "-cp", cp, "V2.java"], cwd=d)
            run(["java", "-cp", f"classes{os.pathsep}{cp}", "V2"], cwd=d, env=env)
    print(f"docs-snippets: {lang} passed")
    return True


def primary_jar(target_dir, artifact):
    """The primary artifact JAR (`<artifact>-<version>.jar`), skipping classifier JARs such as
    `-macos-aarch64.jar` or `-linux-x86_64.jar` whose suffix also ends in a digit."""
    pat = re.compile(rf"{re.escape(artifact)}-\d+(?:\.\d+)+(?:-SNAPSHOT)?\.jar")
    jars = sorted(p for p in target_dir.glob(f"{artifact}-*.jar") if pat.fullmatch(p.name))
    if len(jars) == 1:
        return jars[0]
    # A jar left by an earlier build would be tested in place of the one just built.
    if jars:
        sys.exit(f"docs-snippets: {target_dir} holds jars of several versions ({', '.join(p.name for p in jars)}); run `mvn clean` there")
    sys.exit(f"docs-snippets: no {artifact} jar in {target_dir}")


def java_run(files, d, env, cp):
    """Run the compiled Main as the page says: its run.sh (the trust store from the server's
    certificate, server.pem, and the JVM's options) with $CLASSPATH the client and its
    dependencies; a page without one runs `java -cp classes:CP Main`. Returns stdout."""
    if "run.sh" in files:
        shutil.copy(env["OLIVIADB_CA_FILE"], d / "server.pem")
        return run(["sh", "-eu", "run.sh"], cwd=d, env=dict(env, CLASSPATH=cp), stdout=subprocess.PIPE, text=True).stdout
    return run(["java", "-cp", f"classes{os.pathsep}{cp}", "Main"], cwd=d, env=env, stdout=subprocess.PIPE, text=True).stdout


def group_typed(lang, files, d, server, start_dir, target):
    """A typed clients example: code generated from the schema the `start` server serves, then the
    program built on it and run against that server."""
    name = {"js": "JS"}.get(lang, lang.upper())
    sdk = os.environ.get(f"OLIVIADB_SDK_{name}")
    if not sdk:
        print(f"docs-snippets: *** {d.name} SKIPPED: OLIVIADB_SDK_{name} is not set ***")
        return False
    sdk = pathlib.Path(sdk).resolve()
    env = server.env()
    env["PATH"] = f"{target / 'release'}{os.pathsep}{env['PATH']}"
    if "gen.sh" in files:
        # The schema and, committed beside it, its lock file.
        for f in [*start_dir.glob("*.olv"), *start_dir.glob("*.lock")]:
            shutil.copy(f, d / f.name)
        run(["sh", "-eu", "gen.sh"], cwd=d, env=env, stdout=subprocess.DEVNULL)
    elif d.name.startswith("typed-"):
        # The reference page's programs are API 1; the code is generated here from the served schema.
        for f in [*start_dir.glob("*.olv"), *start_dir.glob("*.lock")]:
            shutil.copy(f, d / f.name)
        out, gen = {"rust": ("bank-app", "rust"), "java": ("src", "java"), "js": (".", "ts"), "python": (".", "python")}[lang]
        run(["oliviadb", "codegen", "bank.olv", "--lang", gen, "--profile", "app", "--out", out], cwd=d, env=env, stdout=subprocess.DEVNULL)
    else:
        # The code the `start` group generated (applications.md, 08-typed.sh).
        made = {"rust": "bank-app", "java": "src", "js": "bank_app_v2.ts", "python": "bank_app_v2.py"}[lang]
        (shutil.copytree if (start_dir / made).is_dir() else shutil.copy)(start_dir / made, d / made)
    if lang == "rust":
        (d / "src").mkdir(exist_ok=True)
        shutil.copy(d / "main.rs", d / "src/main.rs")
        # The generated crate asks for the released `oliviadb`; here the checkout stands in for it.
        # The checkout's own version (the generated crate asks for the core's: they are the release's).
        # The generated crate: the bank's, or the API 2 example's ledger.
        crate = ("ledger", "ledger-app-v2") if (d / "ledger").is_dir() else ("bank-app", "bank-app")
        if d.name.startswith("app-"):
            crate = ("bank-app", "bank-app-v2")
        ver = re.search(r'^version = "(\d+\.\d+)\.\d+', (sdk / "Cargo.toml").read_text(), re.M).group(1)
        (d / "Cargo.toml").write_text(
            '[package]\nname = "typed-example"\nversion = "0.0.0"\nedition = "2021"\npublish = false\n\n'
            f'[dependencies]\noliviadb = "{ver}"\n{crate[1]} = {{ path = "{crate[0]}" }}\n\n'
            f'[patch.crates-io]\noliviadb = {{ path = "{sdk}/oliviadb" }}\n\n[workspace]\n'
        )
        run(["cargo", "build", "-q"], cwd=d)
        got = run(["cargo", "run", "-q"], cwd=d, env=env, capture_output=True, text=True).stdout
    elif lang == "js":
        run(["npm", "run", "-s", "build", "--workspace", "oliviadb-client"], cwd=sdk)
        nm = d / "node_modules/@olivia-db"
        nm.mkdir(parents=True, exist_ok=True)
        (nm / "client").symlink_to(sdk / "oliviadb-client")
        (d / "package.json").write_text('{"type": "module", "private": true}\n')
        (d / "tsconfig.json").write_text(
            '{"compilerOptions": {"strict": true, "noEmit": true, "target": "es2022", "module": "nodenext",'
            ' "moduleResolution": "nodenext", "lib": ["es2022"], "allowImportingTsExtensions": true,'
            ' "verbatimModuleSyntax": true, "erasableSyntaxOnly": true, "skipLibCheck": true, "types": ["node"],'
            ' "typeRoots": ["%s"]}, "files": ["main.ts"]}\n' % (sdk / "node_modules/@types")
        )
        run([str(sdk / "node_modules/.bin/tsc"), "-p", "tsconfig.json"], cwd=d)
        got = run(["node", "main.ts"], cwd=d, env=env, capture_output=True, text=True).stdout
    elif lang == "python":
        env["PYTHONPATH"] = f"{sdk / 'oliviadb-client/src'}{os.pathsep}{d}"
        got = run([sys.executable, "main.py"], cwd=d, env=env, capture_output=True, text=True).stdout
    elif lang == "java":
        pom = sdk / "oliviadb-client/pom.xml"
        run(["mvn", "-B", "-q", "-f", str(pom), "-DskipTests", "package"])
        cp_file = d / "cp.txt"
        run(["mvn", "-B", "-q", "-f", str(pom), "dependency:build-classpath", f"-Dmdep.outputFile={cp_file}"])
        jar = primary_jar(sdk / "oliviadb-client/target", "oliviadb-client")
        cp = f"{jar}{os.pathsep}{cp_file.read_text().strip()}"
        srcs = [str(p) for p in sorted((d / "src").rglob("*.java"))] + ["Main.java"]
        run(["javac", "--release", "17", "-d", "classes", "-cp", cp] + srcs, cwd=d)
        got = java_run(files, d, env, cp)
    want = files.get("main.out")
    if want is not None and not same_output(got, want):
        sys.exit(f"docs-snippets: {d.name} printed\n{got}\nthe page says\n{want}")
    print(f"docs-snippets: {d.name} passed")
    return True


def group_schema(name, files, d, target):
    """The schema language's examples: each `.olv` checked, the invalid ones refused with the
    error the page shows, then the group's scripts."""
    oliviadb = str(target / "release" / "oliviadb")
    profile = re.compile(r"^\s*(profile|psb)\s", re.M)
    for f in sorted(x for x in files if x.endswith(".olv")):
        outs = []
        ok = True
        for cmd in (["schema", "check"], ["profile", "check"]):
            if cmd[0] == "profile" and not profile.search(files[f]):
                continue
            r = subprocess.run([oliviadb, *cmd, f], cwd=d, capture_output=True, text=True)
            outs.append(r.stdout + r.stderr)
            if r.returncode != 0:
                ok = False
                # An example shown as invalid may show the second check's output.
                if not f.endswith(".bad.olv"):
                    break
        out = "".join(outs)
        if f.endswith(".bad.olv"):
            want = files.get(f[: -len(".olv")] + ".err")
            if want is None:
                sys.exit(f"docs-snippets: {name}/{f}: an invalid example without its {f[:-4]}.err")
            if ok:
                sys.exit(f"docs-snippets: {name}/{f} is shown as invalid but passes the checks:\n{out}")
            missing = [x.strip() for x in want.splitlines() if x.strip() and x.strip() not in out]
            if missing:
                sys.exit(f"docs-snippets: {name}/{f} failed with\n{out}\nwithout the page's error {missing}")
        elif not ok:
            sys.exit(f"docs-snippets: {name}/{f} does not pass the checks:\n{out}")
        print(f"docs-snippets: {name}/{f} passed")
    env = dict(os.environ)
    env["PATH"] = f"{target / 'release'}{os.pathsep}{env['PATH']}"
    if "pom.xml" in files and env.get("OLIVIADB_VERSION"):
        # The pages' mvn commands are the reader's; the version under test reaches them here
        # (MAVEN_ARGS, Maven 3.9 or later).
        env["MAVEN_ARGS"] = f"{env.get('MAVEN_ARGS', '')} -Doliviadb.version={env['OLIVIADB_VERSION']}".strip()
    for f in sorted(x for x in files if x.endswith(".sh")):
        if name == "start" and not py and "python3 " in files[f]:
            # The Get started path's native client steps run on the Python client's checkout;
            # without it they are skipped (said loudly) and the rest of the path still runs.
            print(f"docs-snippets: *** {name}/{f} SKIPPED: it runs the Python client, OLIVIADB_SDK_PYTHON is not set ***")
            SKIPPED_SCRIPTS.append(f"{name}/{f}")
            continue
        r = subprocess.run(["sh", "-eu", f], cwd=d, env=env, capture_output=True, text=True)
        if r.returncode != 0:
            sys.exit(f"docs-snippets: {name}/{f} failed ({r.returncode}):\n{r.stdout}\n{r.stderr}")
        want = files.get(f[:-3] + ".out")
        if want is not None and not same_output(r.stdout, want):
            sys.exit(f"docs-snippets: {name}/{f} printed\n{r.stdout}\nthe page says\n{want}")
        print(f"docs-snippets: {name}/{f} passed")


def group_embedded(files, d, target, name="testing-embedded"):
    """The testing page's example of oliviadb-embedded: a test file of a crate that depends on
    this checkout's crate, run with `cargo test`."""
    (d / "src").mkdir(exist_ok=True)
    (d / "src/lib.rs").write_text("")
    (d / "Cargo.toml").write_text(
        '[package]\nname = "docs-embedded"\nversion = "0.0.0"\nedition = "2021"\npublish = false\n\n'
        f'[dev-dependencies]\noliviadb-embedded = {{ path = "{ROOT}/open/crates/oliviadb-embedded" }}\n'
        'serde_json = "1"\n\n[workspace]\n'
    )
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    run(["cargo", "test", "-q"], cwd=d, env=env)
    print(f"docs-snippets: {name} passed")


def group_embedded_database(files, d, target):
    """The embedded database page: the Rust example as `group_embedded`, on Unix the C example,
    built with `cc` against this checkout's library and run on a new directory, and the Python,
    Java and JavaScript examples when OLIVIADB_SDK_PYTHON, _JAVA and _JS name the checkouts."""
    group_embedded(files, d, target, "embedded-database (Rust)")
    if os.name != "posix":
        print("docs-snippets: *** embedded-database (C) SKIPPED: needs `cc` ***")
        return
    run(["cargo", "build", "-q", "-p", "oliviadb-embedded-ffi"], cwd=ROOT, env=dict(os.environ, CARGO_TARGET_DIR=str(target)))
    lib = target / "debug"
    include = ROOT / "open/crates/oliviadb-embedded-ffi/include"
    run(["cc", "-Wall", "-Werror", "-o", "ledger", "ledger.c", "-I", str(include), "-L", str(lib), "-loliviadb_embedded_ffi"], cwd=d)
    env = dict(os.environ, LD_LIBRARY_PATH=str(lib), DYLD_LIBRARY_PATH=str(lib))
    run(["./ledger", "db"], cwd=d, env=env)
    print("docs-snippets: embedded-database (C) passed")
    for lang in ("python", "java", "js"):
        group_embedded_sdk(lang, d, target)


def group_embedded_sdk(lang, d, target):
    sdk = os.environ.get(f"OLIVIADB_SDK_{lang.upper()}")
    if not sdk:
        print(f"docs-snippets: *** embedded-database ({lang}) SKIPPED: OLIVIADB_SDK_{lang.upper()} is not set ***")
        return
    sdk = pathlib.Path(sdk).resolve()
    crate = {"python": "ffi", "java": "jni", "js": "node"}[lang]
    run(["cargo", "build", "-q", "-p", f"oliviadb-embedded-{crate}"], cwd=ROOT, env=dict(os.environ, CARGO_TARGET_DIR=str(target)))
    lib = next(p for p in (target / "debug").glob(f"liboliviadb_embedded_{crate}.*") if p.suffix in (".so", ".dylib"))
    env = dict(os.environ, OLIVIADB_EMBEDDED_LIB=str(lib))
    if lang == "python":
        env["PYTHONPATH"] = str(sdk / "oliviadb-client/src")
        run([sys.executable, "main.py"], cwd=d, env=env)
    elif lang == "js":
        nm = d / "node_modules/@olivia-db"
        nm.mkdir(parents=True, exist_ok=True)
        for package in ("client", "embedded"):
            run(["npm", "run", "-s", "build", "--workspace", f"oliviadb-{package}"], cwd=sdk)
            (nm / package).symlink_to(sdk / f"oliviadb-{package}")
        run(["node", "main.mjs"], cwd=d, env=env)
    else:
        run(["mvn", "-B", "-q", "-f", str(sdk / "pom.xml"), "-pl", "oliviadb-embedded", "-am", "-DskipTests", "install"])
        cp_file = d / "cp.txt"
        run(["mvn", "-B", "-q", "-f", str(sdk / "oliviadb-embedded/pom.xml"), "dependency:build-classpath", f"-Dmdep.outputFile={cp_file}"])
        jar = primary_jar(sdk / "oliviadb-embedded/target", "oliviadb-embedded")
        run(["java", "-cp", f"{jar}{os.pathsep}{cp_file.read_text().strip()}", "Main.java"], cwd=d, env=env)
    print(f"docs-snippets: embedded-database ({lang}) passed")


def group_dli_binding(lang, files, d, target, dli_dir, dli_files):
    sdk = os.environ.get(f"OLIVIADB_SDK_{lang.upper()}")
    if not sdk:
        print(
            f"docs-snippets: *** dli-{lang} SKIPPED: OLIVIADB_SDK_{lang.upper()} is not set (the DL/I binding's "
            "example runs against a checkout of that SDK here, and against the registry's package in the release smoke test) ***"
        )
        return False
    sdk = pathlib.Path(sdk).resolve()
    name = "liboliviadb_dli_jni" if lang == "java" else "liboliviadb_dli"
    libs = [p for p in (target / "release").glob(name + ".*") if p.suffix in (".so", ".dylib")]
    if not libs:
        sys.exit(f"docs-snippets: dli-{lang} needs {name} in {target / 'release'}")
    env = dict(os.environ, OLIVIADB_DLI_LIB=str(libs[0]), OLIVIADB_JNI_LIB=str(libs[0]))
    shutil.copytree(dli_dir / "lib", d / "lib")
    if lang == "rust":
        (d / "src").mkdir(exist_ok=True)
        shutil.copy(d / "main.rs", d / "src/main.rs")
        (d / "Cargo.toml").write_text(
            '[package]\nname = "docs-dli-example"\nversion = "0.0.0"\nedition = "2021"\npublish = false\n\n'
            f'[dependencies]\noliviadb-dli = {{ path = "{sdk}/oliviadb-dli" }}\n\n[workspace]\n'
        )
        got = run(["cargo", "run", "-q", "--", "db", "lib"], cwd=d, env=env, capture_output=True, text=True).stdout
    elif lang == "java":
        pom = sdk / "dli/oliviadb-dli/pom.xml"
        run(["mvn", "-B", "-q", "-f", str(pom), "-DskipTests", "package"])
        jar = primary_jar(sdk / "dli/oliviadb-dli/target", "oliviadb-dli")
        got = run(["java", "-cp", str(jar), "Main.java", "db", "lib"], cwd=d, env=env, capture_output=True, text=True).stdout
    elif lang == "python":
        env["PYTHONPATH"] = str(sdk / "oliviadb-dli/src")
        got = run([sys.executable, "main.py", "db", "lib"], cwd=d, env=env, capture_output=True, text=True).stdout
    if not same_output(got, dli_files["capi.out"]):
        sys.exit(f"docs-snippets: dli-{lang} printed\n{got}\nthe C example prints\n{dli_files['capi.out']}")
    print(f"docs-snippets: dli-{lang} passed")
    return True


def unrun(only, groups, ran, skipped):
    """The groups that should have run and did not (a skipped group is named apart)."""
    if only:
        return [] if only in ran else [only]
    return sorted(g for g in groups if g not in ran and g not in skipped)


def report(only):
    """Prints, per page, how many of its examples belong to a group that ran; with --only, the pages
    of the groups that did."""
    total, done = {}, {}
    for (g, name), md in PAGES.items():
        total[md] = total.get(md, 0) + 1
        done[md] = done.get(md, 0) + (g in RAN and f"{g}/{name}" not in SKIPPED_SCRIPTS)
    for md in sorted(total):
        if done[md] or not only:
            print(f"docs-snippets: {md}: {done[md]} of {total[md]} examples run")


def main():
    only = sys.argv[sys.argv.index("--only") + 1] if "--only" in sys.argv else None
    hidden = swallowed(ROOT)
    if hidden:
        sys.exit("an oliviadb command's exit status is lost in a pipe (write to a file first):\n  "
                 + "\n  ".join(hidden))
    target = pathlib.Path(os.environ.get("OLIVIADB_TARGET", ROOT / "target")).resolve()
    groups = blocks()
    # A group that no page has would run nothing and report success.
    if only and only not in groups:
        sys.exit(f"docs-snippets: no examples of group {only} in docs/")
    global PORTS
    PORTS = pick_ports()
    if PORTS != DOC_PORTS:
        print(f"docs-snippets: ports {DOC_PORTS[0]}/{DOC_PORTS[1]} are in use; the guides run on {PORTS[0]}/{PORTS[1]}")
    work = pathlib.Path(tempfile.mkdtemp(prefix="docs-snippets-"))
    # Removed at exit, failed runs included: each run leaves about 270 MB (servers' data, client
    # builds), and the acceptance runs it many times a day. DOCS_SNIPPETS_KEEP=1 keeps it to debug.
    if os.environ.get("DOCS_SNIPPETS_KEEP") != "1":
        atexit.register(shutil.rmtree, work, ignore_errors=True)
    dirs = {}
    for g, files in groups.items():
        for name, text in files.items():
            p = work / g / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(retarget(text, PORTS) if scripted_group(g) else text)
        dirs[g] = work / g
    # The C example of the DL/I page uses the DBD and PSB its start path shows (guide-dli).
    for name, text in groups.get("guide-dli", {}).items():
        if name.startswith("lib/") and "dli" in groups:
            groups["dli"][name] = text
            p = work / "dli" / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text)
    server = None
    skipped = []
    try:
        if only in (None, "http", "rust", "java", "js", "python", "adapters", "adapters-js"):
            server = Server(target, groups["http"]["shelf.olv"], work, resp=True)
        for g in ["http", "dli", "dli-http", "rust", "java", "js", "python", "adapters", "adapters-js", "dli-rust", "dli-java", "dli-python"]:
            if only and g != only and not (only == "dli-http" and g == "dli"):
                continue
            if g not in groups:
                sys.exit(f"docs-snippets: no examples of group {g} in docs/")
            if g == "http":
                group_http(groups[g], dirs[g], server)
            elif g == "dli":
                group_dli(groups[g], dirs[g], target)
            elif g == "dli-http":
                group_dli_http(groups[g], dirs[g], target, work, dirs["dli"])
            elif g == "adapters":
                if not group_adapters(groups[g], dirs[g], server):
                    skipped.append(g)
            elif g == "adapters-js":
                if not group_adapters_js(groups[g], dirs[g], server):
                    skipped.append(g)
            elif g.startswith("dli-"):
                if not group_dli_binding(g[4:], groups[g], dirs[g], target, dirs["dli"], groups["dli"]):
                    skipped.append(g)
            elif not group_sdk(g, groups[g], dirs[g], server):
                skipped.append(g)
            if g not in skipped:
                RAN.add(g)
    finally:
        if server:
            server.stop()
    if only in (None, "http-quota"):
        quota = Server(target, groups["http-quota"]["shelf.olv"], work, name="quota")
        try:
            group_http(groups["http-quota"], dirs["http-quota"], quota)
            RAN.add("http-quota")
        finally:
            quota.stop()
    # The Get started path, its applications, then the guides: servers started by the pages' own
    # scripts, one at a time (they listen on the same ports).
    scripted = ["start"] + sorted(g for g in groups if g.startswith("guide-"))
    for g in scripted:
        if only and only != g and not (g == "start" and only.startswith(("app-", "typed-"))):
            continue
        if g not in groups:
            sys.exit(f"docs-snippets: no examples of group {g} in docs/")
        ss = ScriptServer(dirs[g])
        mock = models_mock(dirs[g]) if g == "guide-models" else None
        try:
            if not group_script(g, groups[g], dirs[g], target):
                skipped.append(g)
                continue
            RAN.add(g)
            if g == "start":
                for a in ["app-rust", "app-java", "app-js", "app-python"]:
                    if only and only not in (a, "start"):
                        continue
                    if a not in groups:
                        sys.exit(f"docs-snippets: no examples of group {a} in docs/")
                    if not group_typed(a[4:], groups[a], dirs[a], ss, dirs["start"], target):
                        skipped.append(a)
                    else:
                        RAN.add(a)
                for a in ["typed-rust", "typed-java", "typed-js", "typed-python"]:
                    if only and only not in (a, "start"):
                        continue
                    if a not in groups:
                        sys.exit(f"docs-snippets: no examples of group {a} in docs/")
                    if not group_typed(a[6:], groups[a], dirs[a], ss, dirs["start"], target):
                        skipped.append(a)
                    else:
                        RAN.add(a)
        finally:
            ss.stop()
            if mock:
                mock.terminate()
                mock.wait(timeout=30)
    # The API 2 program in four languages (typed clients page): its own schema and server.
    if only is None or only.startswith("api2"):
        if "api2" not in groups:
            sys.exit("docs-snippets: no examples of group api2 in docs/")
        api2 = Server(target, groups["api2"]["orders.olv"], work, name="api2-server")
        try:
            for a in ["api2-rust", "api2-java", "api2-js", "api2-python"]:
                if only and only not in (a, "api2"):
                    continue
                if a not in groups:
                    sys.exit(f"docs-snippets: no examples of group {a} in docs/")
                # One server, one program at a time, each on an empty database.
                api2.restart()
                files = {**groups[a], "main.out": groups["api2"]["main.out"]}
                if not group_typed(a[5:], files, dirs[a], api2, dirs["api2"], target):
                    skipped.append(a)
                else:
                    RAN.update((a, "api2"))
            # Without any SDK checkout the group is skipped with its programs, not run empty.
            if only is None and "api2" not in RAN:
                skipped.append("api2")
        finally:
            api2.stop()
    if only in (None, "testing-embedded"):
        if "testing-embedded" not in groups:
            sys.exit("docs-snippets: no examples of group testing-embedded in docs/")
        group_embedded(groups["testing-embedded"], dirs["testing-embedded"], target)
        RAN.add("testing-embedded")
    if only in (None, "embedded-database"):
        if "embedded-database" not in groups:
            sys.exit("docs-snippets: no examples of group embedded-database in docs/")
        group_embedded_database(groups["embedded-database"], dirs["embedded-database"], target)
        RAN.add("embedded-database")
    # The schema language's examples: the command-line checks only, no server.
    for g in sorted(x for x in groups if x.startswith("schema-")):
        if only and only != g:
            continue
        group_schema(g, groups[g], dirs[g], target)
        RAN.add(g)
    if only and only.startswith("schema-") and only not in groups:
        sys.exit(f"docs-snippets: no examples of group {only} in docs/")
    report(only)
    missing = unrun(only, groups, RAN, skipped)
    if missing:
        sys.exit(f"docs-snippets: {', '.join(missing)} ran no example"
                 + (f" (skipped: {', '.join(skipped)})" if skipped else ""))
    skipped += SKIPPED_SCRIPTS
    if skipped:
        print(f"docs-snippets: passed, with the {', '.join(skipped)} examples SKIPPED (not run here)")
    else:
        print("docs-snippets: all examples passed")


if __name__ == "__main__":
    main()
