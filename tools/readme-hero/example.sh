#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Checks the request shown in the README banner against an `oliviadb` on PATH: loads the
# customer of the picture into a development server and reads it back as one tree.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
port=${PORT:-18765}
oliviadb dev "$here/bank.olv" --dir "$tmp/dev" --port "$port" >"$tmp/log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; rm -rf "$tmp"' EXIT
url=http://127.0.0.1:$port
n=0
until curl -fsS "$url/readyz" >/dev/null 2>&1; do
  n=$((n + 1))
  [ "$n" -lt 100 ] || { cat "$tmp/log"; exit 1; }
  sleep 0.1
done
auth="authorization: Token $(cat "$tmp/dev/api-key")"
put() {
  curl -fsS -H "$auth" -H 'content-type: application/json' -X POST "$url/v1/aggregates/$1" \
    -d "{\"fields\": $2}" >/dev/null
}
put Customer/42 '{"name": "Olivia Stone"}'
put Customer/42/Account/1001 '{"balance": "2450.00"}'
put Customer/42/Account/2207 '{"balance": "310.50"}'
put Customer/42/Account/1001/Txn/2026-12-01 '{"amount": "-40.00"}'
put Customer/42/Account/1001/Txn/2026-12-03 '{"amount": "1200.00"}'
put Customer/42/Account/2207/Txn/2026-12-02 '{"amount": "-12.50"}'
curl -fsS -H "$auth" "$url/v1/aggregates/Customer/42?tree=true"
echo
