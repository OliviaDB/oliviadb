/* SPDX-License-Identifier: Apache-2.0 */
/* OliviaDB embedded: the database in the caller's process (C ABI version 2).
 *
 * A handle is one database: on disk (oliviadb_embedded_open_at: the data directory of
 * oliviadb-server) or temporary (oliviadb_embedded_open: removed by close). Requests are those of
 * the network API, answered as the server answers them (docs/embedded-database.md). Strings are
 * UTF-8, not NUL-terminated, given with their length. A returned buffer is freed with
 * oliviadb_embedded_free. A handle may be used by several threads; a child process after fork
 * must not use its parent's. */
#ifndef OLIVIADB_EMBEDDED_H
#define OLIVIADB_EMBEDDED_H
#include <stddef.h>
#include <stdint.h>

/* 2 (0.7.1) added open_at, shutdown, admin_request, backup, restore and release_history; every
 * function of version 1 is unchanged. */
#define OLIVIADB_EMBEDDED_ABI_VERSION 2

uint32_t oliviadb_embedded_abi_version(void);

/* Opens a store for the schema source. Returns NULL and sets *err (a message, free it) when the
 * schema is refused. */
void *oliviadb_embedded_open(const uint8_t *schema, size_t schema_len, uint8_t **err, size_t *err_len);

/* Opens the database in the directory `dir`. mode: 0 create (the directory is missing or
 * empty), 1 open an existing one, 2 open or create. durability: 0 a commit is on disk before it is
 * acknowledged; 1 no sync, a crash of the system or a power failure may lose data and may leave a
 * database that does not open. Returns NULL and sets *err when refused; nothing was changed. */
void *oliviadb_embedded_open_at(const uint8_t *dir, size_t dir_len,
                                const uint8_t *schema, size_t schema_len,
                                uint32_t mode, uint32_t durability,
                                uint8_t **err, size_t *err_len);

/* Closes the database and keeps the handle: waits for the calls in progress; later calls fail.
 * Returns 0, or -1 and *err. oliviadb_embedded_close frees the handle. */
int32_t oliviadb_embedded_shutdown(void *h, uint8_t **err, size_t *err_len);

/* oliviadb_embedded_request with the admin scope (erasure, confirmations, operator reports). */
int32_t oliviadb_embedded_admin_request(void *h, const uint8_t *tenant, size_t tenant_len,
                                        const uint8_t *principal, size_t principal_len,
                                        const uint8_t *method, size_t method_len,
                                        const uint8_t *path, size_t path_len,
                                        const uint8_t *body, size_t body_len,
                                        uint16_t *status, uint8_t **out, size_t *out_len);

/* Copies the open database to the directory `out`, which must not exist. 0, or -1 and *err. */
int32_t oliviadb_embedded_backup(void *h, const uint8_t *out, size_t out_len, uint8_t **err, size_t *err_len);

/* A new data directory `dir` from the backup in `backup`. 0, or -1 and *err. */
int32_t oliviadb_embedded_restore(const uint8_t *backup, size_t backup_len,
                                  const uint8_t *dir, size_t dir_len, uint8_t **err, size_t *err_len);

/* Releases old history now. 0 released; 1 nothing may be released yet (*out says why); -1 failed. */
int32_t oliviadb_embedded_release_history(void *h, uint8_t **out, size_t *out_len);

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
/* Closes the database if it is open and frees the handle, which must not be in use. */
void oliviadb_embedded_close(void *h);
#endif
