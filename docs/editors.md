<!-- SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial -->
# Editor support

Schemas and access profiles are written in OliviaDB's schema language, in `.olv` files
([schema language](schema-language.md)). Editor support checks them while you type: an error is
underlined where it is, with the message `oliviadb schema check` would print, before the file
reaches a server. It also completes statements, types and names, explains each keyword (with its
IMS equivalent: `aggregate` is a DBD, `child` a SEGM, `profile` a PSB), jumps to declarations and
formats the file.

There are two plugins, both Apache-2.0:

* **VS Code**: the extension of the repository `oliviadb-vscode`;
* **IntelliJ IDEA** 2024.1 and later (and the other IntelliJ-based IDEs): the plugin of
  `oliviadb-intellij`. It also has an explorer of a server's records (tool window *OliviaDB*).

Both get their checks from the same program, the language server `oliviadb-lsp`, which the
editor starts as a separate process. Without it the plugins only highlight the syntax.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/editors.svg"

<figcaption>VS Code and IntelliJ start oliviadb-lsp as a separate process and speak the Language Server Protocol over its standard input and output; it checks the text with the same code as oliviadb schema check</figcaption>
</figure>

## 1. Get the language server

`oliviadb-lsp` is in every release archive of OliviaDB, beside `oliviadb` and `oliviadb-server`
([run the server](run.md) shows how to download and unpack one). Put that directory on your
`PATH`, or note the program's full path for the settings below. To build it instead, from a
checkout of the core repository:

```sh
cargo build --release -p oliviadb-lsp      # target/release/oliviadb-lsp
```

## 2. Install the plugin

The plugins are not on the VS Code Marketplace or the JetBrains Marketplace yet. Each
repository's release workflow attaches the package to its GitHub release (a `.vsix` for VS Code,
a `.zip` for IntelliJ); until a release is published there, build the package from source.

=== "VS Code"

    Needs Node.js 22. Build the `.vsix` and install it:

    ```sh
    git clone https://github.com/OliviaDB/oliviadb-vscode && cd oliviadb-vscode
    npm ci && npx tsc -p . && npx vsce package --no-update-package-json -o oliviadb.vsix
    code --install-extension oliviadb.vsix
    ```

    (In the editor instead: *Extensions* view, `...` menu, *Install from VSIX...*.)

    Then tell it where the language server is, unless `oliviadb-lsp` is on `PATH`: the
    setting `oliviadb.lsp.path` (*Settings*, search "oliviadb"), or the environment variable
    `OLIVIADB_LSP` of the editor's process. `oliviadb.lsp.args` adds arguments. After a new
    build of the server, run the command *OliviaDB: Restart the schema language server*.

=== "IntelliJ IDEA"

    Needs JDK 21 to build. Build the plugin's `.zip`:

    ```sh
    git clone https://github.com/OliviaDB/oliviadb-intellij && cd oliviadb-intellij
    ./gradlew buildPlugin      # build/distributions/oliviadb-intellij-<version>.zip
    ```

    In the IDE:

    1. *Settings → Plugins → Marketplace*: install **LSP4IJ** (Red Hat's language server
       client; the OliviaDB plugin depends on it and does not bundle it).
    2. *Settings → Plugins → ⚙ → Install Plugin from Disk...*: choose the `.zip`, restart the
       IDE.
    3. The IDE finds the language server on `PATH`, or through the environment variable
       `OLIVIADB_LSP` of the IDE's process (or `lspPath` in the project's
       `.idea/oliviadb.xml`).

    The *OliviaDB* tool window takes the server's node URLs, a CA file and the API key (kept
    in the IDE's password safe) for the explorer.

## 3. Check it works

Open a `.olv` file. A valid schema shows no marks:

<!-- test: schema-editors/shelf.olv -->
```text
schema shelf version 1

aggregate Shelf {
  key id: string(16)
  1 label: string(40)
  2 count: int32
}
```

Type a wrong type name, `int23` instead of `int32`:

<!-- test: schema-editors/shelf.bad.olv -->
```text
schema shelf version 1

aggregate Shelf {
  key id: string(16)
  1 label: string(40)
  2 count: int23
}
```

The editor underlines `int23` on line 6 and shows the message `oliviadb schema check`
prints for the file (both examples are checked in CI, `tools/docs-snippets.py`, group
`schema-editors`):

<!-- test: schema-editors/shelf.bad.err -->
```text
shelf.bad.olv:6:12: unknown type "int23" (string(n), bytes(n), int8..int64, uint8..uint64, decimal(p,s), date, timestamp, bool, float64, text, enum {...}, ref)
```

If nothing is underlined, the language server did not start: VS Code says so once in a
notification, IntelliJ in *LSP Consoles* (*View → Tool Windows*). Check the path above.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, set up OliviaDB schema editing for this repository:
    install oliviadb-lsp from the release archive, add a .vscode/settings.json with
    oliviadb.lsp.path, and add a CI step that runs `oliviadb schema check` and
    `oliviadb profile check` on every .olv file, so what the editor flags also fails the build.
    ```

## What the language server does

`oliviadb-lsp` (crate `open/crates/oliviadb-lsp`) is a language server of the schema
language (`spec/schema.md` 7) over the Language Server Protocol 3.17, on standard input and
output. Any editor with an LSP client can use it the same way (Neovim, Emacs, Helix, Zed):
start `oliviadb-lsp` for files ending in `.olv`, language id `olv`.

| request | what it gives |
|---|---|
| `publishDiagnostics` (on open and change) | the syntax error, or every failed check, at the line and column `oliviadb_schema::load` reports (the token there is the range) |
| `completion` | the statements the enclosing block takes (top level; `aggregate`/`child`; `profile`), the types after a field's `:`, the declared aggregates, node types and indexes; keywords carry their IMS equivalent |
| `hover` | a keyword: what it declares and its IMS equivalent (the table of `spec/schema.md` 2); a declared name: its kind, path and declaration line |
| `definition` | aggregates, node types, fields, indexes and profiles, at their declaration |
| `formatting` | the layout of `oliviadb schema fmt`; a text with `//` comments is refused (RequestFailed), since the formatter writes the schema, not its comments |

Positions are converted between the protocol's UTF-16 code units and the schema's
characters with each line's text. Names stay known from the last text that parsed while a
text is being edited.

Tests: `open/crates/oliviadb-lsp/tests/protocol.rs` (the binary spoken to as an editor does);
each plugin's repository tests its own side (`./check.sh` there).
Open: comments kept by the formatter; references and rename; completion of grant paths
segment by segment; the plugins on their Marketplaces.
