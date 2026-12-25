<!-- SPDX-License-Identifier: Apache-2.0 -->
# n8n

`n8n-nodes-oliviadb` is a community node for [n8n](https://n8n.io/) with two resources,
**Memory** (remember, recall) and **State** (put, get, search, delete), and the credential type
**OliviaDB API**. An n8n AI Agent can use the node as a tool.

Tested with n8n **2.50.17**. 

## Install

The package is on npm since 0.7.0. On a self-hosted n8n open Settings, Community nodes, Install,
and enter `n8n-nodes-oliviadb`
([n8n's guide](https://docs.n8n.io/integrations/community-nodes/installation/)). It is not a
verified community node. The tests run the built node
copied into `~/.n8n/nodes`.

To build it from the [JavaScript repository](https://github.com/OliviaDB/oliviadb-js) instead:

```sh
npm ci && npm run build -w n8n-nodes-oliviadb
mkdir -p ~/.n8n/nodes/node_modules/n8n-nodes-oliviadb
cp -r adapters/n8n/package.json adapters/n8n/dist ~/.n8n/nodes/node_modules/n8n-nodes-oliviadb/
```

Restart n8n.

## Credentials

Create a credential of the type **OliviaDB API** with the server's URL and an API key that has
the `read` and `write` scopes, never an admin key ([keys and scopes](identity-access.md)). For a private
certificate set `NODE_EXTRA_CA_CERTS` to its PEM file in n8n's environment.

**One key for several people shares their memory: each of them can get the facts the others told
the agent.** The thread only ranks recall. Make one credential per person, each with a key that has a
`principal` of its own:

```json
{"sha256": "<sha256 of Ann's key>", "tenant": "acme", "principal": "ann", "scopes": ["read", "write"]},
{"sha256": "<sha256 of Ben's key>", "tenant": "acme", "principal": "ben", "scopes": ["read", "write"]}
```

## A workflow

Import
[`remember-and-recall.json`](https://github.com/OliviaDB/oliviadb-js/blob/main/adapters/n8n/examples/remember-and-recall.json),
set the credential on its nodes and run it. It stores a memory and recalls it.

**Step ID** of a `remember` makes it happen once: by default it is made of the execution, the
previous node and the item, so a retried item is not stored twice. A **Search** gives one item per
document, and a namespace is written `users/ann`. When the server refuses a request the node
fails, or gives an `error` item if "Continue On Fail" is set.

## What was tried with a model

Three runs on n8n 2.50.17 with OliviaDB 0.6.6 and the model
`nvidia/nemotron-3-ultra-550b-a55b:free` through OpenRouter: an AI Agent stored a fact with the
node as its tool and an AI Agent in a later execution recalled it, three times of three. That is a
smoke test, not a measure of the model.
