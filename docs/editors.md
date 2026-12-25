<!-- SPDX-License-Identifier: Apache-2.0 -->
# Editor support

Schemas and access profiles are written in OliviaDB's schema language, in `.olv` files
([schema language](schema-language.md)). Editor support checks them while you type: an error is
underlined where it is, with the message `oliviadb schema check` would print, before the file
reaches a server. It also completes statements, types and names, explains each keyword (with its
IMS equivalent: `aggregate` is a DBD, `child` a SEGM, `profile` a PSB), jumps to declarations and
formats the file.

The editor support is the language server `oliviadb-lsp`, which the editor starts as a separate
process and speaks the Language Server Protocol 3.17 to. It ships in every release archive of
OliviaDB. Any editor with an LSP client can use it (VS Code with a generic LSP client extension,
IntelliJ-based IDEs with the LSP4IJ plugin, Neovim, Helix, Emacs, Zed).

!!! note "Dedicated plugins are not published yet"
    A VS Code extension and an IntelliJ plugin for OliviaDB are planned. Their repositories
    are not public and no `.vsix` or plugin `.zip` is attached to a release, so there is nothing
    to install from GitHub. Until they are published, use `oliviadb-lsp` with a generic LSP
    client, as below.

<figure class="olv-diagram" markdown>

--8<-- "docs/assets/diagrams/editors.svg"

<figcaption>An editor starts oliviadb-lsp as a separate process and speaks the Language Server Protocol over its standard input and output; it checks the text with the same code as oliviadb schema check</figcaption>
</figure>

## 1. Get the language server

`oliviadb-lsp` is in every release archive of OliviaDB, beside `oliviadb` and `oliviadb-server`
([run the server](run.md) shows how to download and unpack one). Put that directory on your
`PATH`, or note the program's full path for the settings below. To build it instead, from a
checkout of the core repository:

```sh
cargo build --release -p oliviadb-lsp      # target/release/oliviadb-lsp
```

## 2. Connect an editor

Start `oliviadb-lsp` (no arguments, standard input and output) for files ending in `.olv`,
language id `olv`.

=== "Neovim"

    ```lua
    vim.filetype.add({ extension = { olv = "olv" } })
    vim.api.nvim_create_autocmd("FileType", {
      pattern = "olv",
      callback = function()
        vim.lsp.start({ name = "oliviadb-lsp", cmd = { "oliviadb-lsp" },
                        root_dir = vim.fn.getcwd() })
      end,
    })
    ```

=== "Helix"

    In `languages.toml`:

    ```toml
    [language-server.oliviadb-lsp]
    command = "oliviadb-lsp"

    [[language]]
    name = "olv"
    scope = "source.olv"
    file-types = ["olv"]
    language-servers = ["oliviadb-lsp"]
    ```

=== "VS Code"

    Install an extension that runs a language server you name (a generic LSP client) and
    configure it with the command `oliviadb-lsp` and the file pattern `**/*.olv`. The exact
    settings are those of the extension you chose.

=== "IntelliJ IDEA"

    Install **LSP4IJ** (Red Hat's language server client) from the JetBrains Marketplace, then
    add a user-defined language server: command `oliviadb-lsp`, file name pattern `*.olv`,
    language id `olv`.

The VS Code and IntelliJ settings above follow those tools' documentation; the server
itself is tested as an editor drives it (see the end of this
page).

## 3. Check it works

Open a `.olv` file. A valid schema shows no marks:

<!-- test: schema-editors/shelf.olv -->
```text
schema shelf version 1

aggregate Shelf {
  key id: string(16)
  label: string(40)
  count: int32
}
```

Type a wrong type name, `int23` instead of `int32`:

<!-- test: schema-editors/shelf.bad.olv -->
```text
schema shelf version 1

aggregate Shelf {
  key id: string(16)
  label: string(40)
  count: int23
}
```

The editor underlines `int23` on line 6 and shows the message `oliviadb schema check`
prints for the file (both examples are checked in CI, `tools/docs-snippets.py`, group
`schema-editors`):

<!-- test: schema-editors/shelf.bad.err -->
```text
shelf.bad.olv:6:10: unknown type "int23" (string(n), bytes(n), int8..int64, uint8..uint64, decimal(p,s), date, timestamp, bool, float64, text, enum {...}, ref)
```

If nothing is underlined, the language server did not start; the editor's LSP log says why. Check that `oliviadb-lsp` is on `PATH` or give the editor its full path.

!!! agent "Ask your agent"
    ```text
    Using the oliviadb-develop skill, set up OliviaDB schema editing for this repository:
    install oliviadb-lsp from the release archive, connect my editor to it, and add a CI step that runs `oliviadb schema check` and
    `oliviadb profile check` on every .olv file, so what the editor flags also fails the build.
    ```

## What the language server does

`oliviadb-lsp` (crate `open/crates/oliviadb-lsp`) is a language server of the schema
language (`spec/schema.md` 7) over the Language Server Protocol 3.17, on standard input and
output. Any editor with an LSP client can use it the same way (Neovim, Emacs, Helix, Zed):
start `oliviadb-lsp` for files ending in `.olv`, language id `olv`.

| request | what it gives |
|---|---|
| `publishDiagnostics` (on open and change) | the syntax error, every failed schema or profile check (severity 1), and schema/profile warnings (severity 2), at the line and column `oliviadb_schema` reports (the token there is the range) |
| `completion` | the statements the enclosing block takes (top level; `aggregate`/`child`; `profile`), the types after a field's `:`, the declared aggregates, node types and indexes; keywords carry their IMS equivalent |
| `hover` | a keyword: what it declares and its IMS equivalent (the table of `spec/schema.md` 2); a declared name: its kind, path and declaration line |
| `definition` | aggregates, node types, fields, indexes and profiles, at their declaration |
| `formatting` | the layout of `oliviadb schema fmt`; a text with `//` comments is refused (RequestFailed), since the formatter writes the schema, not its comments |

A message the server cannot use does not end it (issue 136): a body that is not JSON (invalid
UTF-8, malformed JSON, a lone surrogate in a text) is answered with -32700 and the server reads
on; a request before `initialize` gets -32002; a request without `textDocument.uri` or a
position gets -32602. A `Content-Length` above 64 MiB ends the server with a message on
standard error and exit code 1, since the stream cannot be read on from it. `oliviadb-lsp --help` prints its usage. The top level offers the declaring keywords only (`schema`, `aggregate`,
`index`, `profile`), not the names of the schema (`schema` is omitted once the file already
has its `schema` line).

Positions are converted between the protocol's UTF-16 code units and the schema's
characters with each line's text. Names stay known from the last text that parsed while a
text is being edited.

Tests: `open/crates/oliviadb-lsp/tests/protocol.rs` (the binary spoken to as an editor does);

Open: comments kept by the formatter; references and rename; completion of grant paths
segment by segment; the VS Code and IntelliJ plugins.
