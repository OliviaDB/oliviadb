#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Entry point of the oliviadb-mcp image (docker/mcp.Dockerfile): the stdio MCP server over the memory
# in /data. The identity comes from the environment (OLIVIADB_TENANT, OLIVIADB_PRINCIPAL,
# OLIVIADB_SCOPES: comma-separated read, write, admin, memory_audit; OLIVIADB_PROFILES is the
# deprecated alias, used when OLIVIADB_SCOPES is not set); arguments after the image
# name are passed on to oliviadb-mcp (for example --teams a,b).
set -eu
exec /usr/local/bin/oliviadb-mcp --dir /data \
  --tenant "${OLIVIADB_TENANT:-demo}" \
  --principal "${OLIVIADB_PRINCIPAL:-agent}" \
  --scopes "${OLIVIADB_SCOPES:-${OLIVIADB_PROFILES:-read,write}}" "$@"
