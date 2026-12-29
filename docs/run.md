<!-- SPDX-License-Identifier: Apache-2.0 -->
# 1. Run the server

The server is `oliviadb-server`: one process serving, when configured, the native protocol,
and always MCP, the HTTPS network API and the web console. The command-line tool `oliviadb`
checks schemas and runs maintenance. Pick one of the ways to get them (Homebrew installs the release binaries).

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/run.svg"

<figcaption>Three ways to get the server, one configuration, two ports and the data directory</figcaption>
</figure>

=== "Container image"

    Linux `amd64` and `arm64`, on GitHub's registry and Docker Hub. The image makes a
    self-signed certificate and an API key at its first start, in the volume `/data`.

    ```sh
    docker run -d --name oliviadb -p 127.0.0.1:8443:8443 -p 127.0.0.1:7655:7655 \
      -e OLIVIADB_NATIVE=1 -e OLIVIADB_PRINCIPAL=app -e OLIVIADB_TENANT=acme \
      -v oliviadb-data:/data ghcr.io/oliviadb/oliviadb:0.7
    until [ "$(docker inspect -f '{{.State.Health.Status}}' oliviadb)" = healthy ]; do sleep 1; done
    docker exec oliviadb cat /data/api-key > api-key        # the generated API key
    docker cp oliviadb:/data/tls/server.pem server.pem       # its certificate, to trust it
    ```

    Port 8443 is HTTPS, 7655 the native protocol (`OLIVIADB_NATIVE=1`). `OLIVIADB_PRINCIPAL`
    and `OLIVIADB_TENANT` name the identity the key belongs to (defaults `operator` and
    `demo`); step 4 gives that principal a profile. Every variable and what `/data` holds:
    [the container image](docker.md). On Kubernetes or OpenShift use the
    [Helm chart](kubernetes.md) instead of `docker run`.

=== "Release binaries"

    Each [release](https://github.com/OliviaDB/oliviadb/releases) has one archive per
    platform ([platforms](platforms.md)): `oliviadb-v0.7.1-<target>.tar.gz` for
    `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`,
    `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` and `x86_64-apple-darwin`, with
    `SHA256SUMS` and an SPDX SBOM (`oliviadb-v0.7.1.spdx.json`: for each archive the crates its binaries
    are built from, with their registry checksums, and the SHA-256 of each binary; test crates and the
    fuzzing workspace are not in it).

    ```sh
    curl -fsSLO https://github.com/OliviaDB/oliviadb/releases/download/v0.7.1/oliviadb-v0.7.1-x86_64-unknown-linux-gnu.tar.gz
    tar -xzf oliviadb-v0.7.1-x86_64-unknown-linux-gnu.tar.gz
    export PATH="$PWD/oliviadb-v0.7.1-x86_64-unknown-linux-gnu:$PATH"
    ```

    To check what you downloaded: the archive against `SHA256SUMS`, and `SHA256SUMS` against its
    keyless signature, made by the release workflow of `OliviaDB/oliviadb` for the tag
    ([cosign](https://docs.sigstore.dev/cosign/system_config/installation/) 2.5 or later); the
    archives also carry GitHub build provenance (`gh attestation verify`):

    ```sh
    B=https://github.com/OliviaDB/oliviadb/releases/download/v0.7.1
    curl -fsSLO $B/SHA256SUMS && curl -fsSLO $B/SHA256SUMS.sigstore.json
    sha256sum --ignore-missing -c SHA256SUMS            # macOS: shasum -a 256 --ignore-missing -c SHA256SUMS
    cosign verify-blob --bundle SHA256SUMS.sigstore.json \
      --certificate-identity https://github.com/OliviaDB/oliviadb/.github/workflows/release.yml@refs/tags/v0.7.1 \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com SHA256SUMS
    gh attestation verify oliviadb-v0.7.1-x86_64-unknown-linux-gnu.tar.gz --repo OliviaDB/oliviadb
    ```

    The release also carries SLSA Build Level 3 provenance, `oliviadb-<tag>.intoto.jsonl`, made by
    the SLSA generic generator over the archives, the SBOM and `SHA256SUMS`. Check an archive
    against it with [slsa-verifier](https://github.com/slsa-framework/slsa-verifier) (2.7 or later):

    ```sh
    curl -fsSLO $B/oliviadb-v0.7.1.intoto.jsonl
    slsa-verifier verify-artifact oliviadb-v0.7.1-x86_64-unknown-linux-gnu.tar.gz \
      --provenance-path oliviadb-v0.7.1.intoto.jsonl \
      --source-uri github.com/OliviaDB/oliviadb --source-tag v0.7.1
    ```

    Then write a configuration and start the server, as below.

=== "Homebrew"

    On macOS and Linux (`arm64` and `x86_64`), Homebrew installs the release archive of the
    latest version from the tap at
    [github.com/OliviaDB/homebrew-tap](https://github.com/OliviaDB/homebrew-tap): the binaries
    `oliviadb`, `oliviadb-server`, `oliviadb-sql-server`, `oliviadb-mcp` and `oliviadb-lsp`, and
    the DL/I library and header.

    ```sh
    brew tap oliviadb/tap
    brew trust --formula oliviadb/tap/oliviadb   # Homebrew 7 and later
    brew install oliviadb
    oliviadb --version
    ```

    `brew upgrade oliviadb` installs a new release. Then write a configuration and start the
    server, as below.

=== "From source"

    Rust as pinned in `rust-toolchain.toml` of the repository:

    ```sh
    git clone https://github.com/OliviaDB/oliviadb && cd oliviadb
    cargo build --release -p oliviadb-server -p oliviadb-ops
    export PATH="$PWD/target/release:$PATH"
    ```

    Then write a configuration and start the server, as below.

## Start the binary with a configuration

The binary takes one JSON configuration file (`--config`). This one listens on this machine
only, over TLS with a self-signed certificate for `localhost`, with one API key. The server
keeps only the key's SHA-256 (`oliviadb-server --hash-key`), so the key itself stays in your
file `api-key`.

<!-- test: start/01-run.sh -->
```sh
# A certificate for localhost (use your own in production: "tls" below names its files).
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -nodes -days 365 \
  -subj /CN=localhost -addext subjectAltName=DNS:localhost,IP:127.0.0.1 \
  -addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=serverAuth \
  -keyout server.key -out server.pem 2>/dev/null
# An API key: you keep the key, the server gets its hash.
(umask 077; openssl rand -hex 24 > api-key)
cat > config.json <<EOF
{"listen": "127.0.0.1:8443", "native_listen": "127.0.0.1:7655", "dir": "data",
 "tls": {"cert": "server.pem", "key": "server.key"},
 "api_keys": [{"sha256": "$(oliviadb-server --hash-key - < api-key)",
               "tenant": "acme", "principal": "app", "scopes": ["read", "write"]}]}
EOF
oliviadb-server --config config.json >> server.log 2>&1 &
echo $! > oliviadb.pid
# Ready when /readyz answers.
until curl -fs -o /dev/null --cacert server.pem https://localhost:8443/readyz; do sleep 0.2; done
```

* `listen`: HTTPS (plain HTTP is served on a loopback address only, when `tls` is absent). It has a default,
  `127.0.0.1:8080`, so a configuration that gives only `native_listen` opens the HTTP API on that address as well.
* `native_listen`: the native protocol (default port 7655), TLS with the same certificate.
* `dir`: where the server keeps everything: this is the database (step 3).
* `api_keys`: who may connect. `scopes` are the key's scopes (`profiles` is the name of 0.5, still
  accepted): `read` for reads, `write` for writes, `admin` for operator reports and erasure. `act_for` (with an `id`) lets a
  service key send requests on behalf of end users ([network API](network-api.md#on-behalf-of-an-end-user)).

Every member of the file: [network API, configuration](network-api.md#authentication) and
the comment at the top of `open/crates/oliviadb-server/src/config.rs`. Stop the server with
`kill $(cat oliviadb.pid)`; it keeps its data in `dir` across restarts.

### Embedding the server

In Rust, use `oliviadb_server::config::Config::from_value(base, value)` when
the application and server share one JSON file. Consume only the application's
own fields first. Pass the remaining object and the original file's parent
directory: relative paths and unknown settings are handled as in `Config::load`.
There is no need to write a second configuration file.

## With your coding agent

With the OliviaDB skills installed ([step 0](get-started.md#step-0-give-your-coding-agent-the-oliviadb-skills)), the agent does this step from one request, and runs the commands above:

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, start OliviaDB locally from the container image with
    the native protocol on, and give me the API key file and the CA file to connect with.
    ```

Next: [connect](connect.md).
