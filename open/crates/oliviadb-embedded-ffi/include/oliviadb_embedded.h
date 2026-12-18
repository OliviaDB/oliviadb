/* SPDX-License-Identifier: Apache-2.0 */
/* OliviaDB embedded aggregates: the aggregate engine in the caller's process (C ABI version 1).
 *
 * One handle is one store (a temporary directory, removed by oliviadb_embedded_close) with the
 * schema it was opened with; requests are those of the network API's native routes, answered as
 * the server answers them (docs/embedded-aggregates.md). Strings are UTF-8, not NUL-terminated,
 * given with their length. A returned buffer is freed with oliviadb_embedded_free. */
#ifndef OLIVIADB_EMBEDDED_H
#define OLIVIADB_EMBEDDED_H
#include <stddef.h>
#include <stdint.h>

#define OLIVIADB_EMBEDDED_ABI_VERSION 1

uint32_t oliviadb_embedded_abi_version(void);

/* Opens a store for the schema source. Returns NULL and sets *err (a message, free it) when the
 * schema is refused. */
void *oliviadb_embedded_open(const uint8_t *schema, size_t schema_len, uint8_t **err, size_t *err_len);

/* The name of a tenant no request has used. Free the result. */
int32_t oliviadb_embedded_fresh_tenant(void *h, uint8_t **out, size_t *out_len);

/* One request as `principal` of `tenant`: *status is the HTTP status (a refusal too); *out is the
 * JSON answer or the problem document. Returns 0, or -1 when the call itself failed (*out is a
 * message). `body` may be NULL (no body). */
int32_t oliviadb_embedded_request(void *h, const uint8_t *tenant, size_t tenant_len,
                                  const uint8_t *principal, size_t principal_len,
                                  const uint8_t *method, size_t method_len,
                                  const uint8_t *path, size_t path_len,
                                  const uint8_t *body, size_t body_len,
                                  uint16_t *status, uint8_t **out, size_t *out_len);

/* Loads NDJSON operations (one JSON object per line, as `oliviadb-testkit` fixtures). Returns the
 * number of operations or -1 (*out is a message). */
int64_t oliviadb_embedded_load_ndjson(void *h, const uint8_t *tenant, size_t tenant_len,
                                      const uint8_t *principal, size_t principal_len,
                                      const uint8_t *text, size_t text_len,
                                      uint8_t **out, size_t *out_len);

void oliviadb_embedded_free(uint8_t *buf, size_t len);
void oliviadb_embedded_close(void *h);
#endif
