/* SPDX-License-Identifier: Apache-2.0 */
/* The C caller that tests/c_kill.rs kills: writer DIR SCHEMA-FILE ACKED-FILE ROUND. It commits
 * transactions of two inserts and notes each acknowledged one. */
#include "oliviadb_embedded.h"
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define S(x) (const uint8_t *)(x), strlen(x)

static void fail(const char *what, const uint8_t *msg, size_t n) {
    fprintf(stderr, "%s: %.*s\n", what, (int)n, (const char *)msg);
    exit(1);
}

int main(int argc, char **argv) {
    if (argc != 5) return 2;
    char schema[4096];
    FILE *f = fopen(argv[2], "rb");
    if (!f) return 2;
    size_t schema_len = fread(schema, 1, sizeof schema, f);
    fclose(f);
    int acked = open(argv[3], O_WRONLY | O_CREAT | O_APPEND, 0600);
    if (acked < 0) return 2;
    uint8_t *out = NULL;
    size_t out_len = 0;
    void *h = oliviadb_embedded_open_at(S(argv[1]), (const uint8_t *)schema, schema_len, 2, 0, &out, &out_len);
    if (!h) fail("open", out, out_len);
    for (unsigned long i = 0;; i++) {
        char body[512], line[64];
        snprintf(body, sizeof body,
                 "{\"ops\":[{\"op\":\"insert\",\"path\":\"Account/r%s-0-%lua\",\"fields\":{\"balance\":\"1.00\"}},"
                 "{\"op\":\"insert\",\"path\":\"Account/r%s-0-%lub\",\"fields\":{\"balance\":\"1.00\"}}]}",
                 argv[4], i, argv[4], i);
        uint16_t status = 0;
        if (oliviadb_embedded_request(h, S("t"), S("svc"), S("POST"), S("/v1/txn"), S(body), &status, &out, &out_len) != 0 || status != 200)
            fail("txn", out, out_len);
        oliviadb_embedded_free(out, out_len);
        int n = snprintf(line, sizeof line, "%lu\n", i);
        if (write(acked, line, (size_t)n) != n) return 2;
    }
}
