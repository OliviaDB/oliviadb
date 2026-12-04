/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* Client mode (C ABI 14): one program of a concurrency test, against the server the
 * environment names (OLIVIADB_DLI_SERVER, OLIVIADB_DLI_KEY), on the database of client.c.
 *   hold KEY VALUE: replace record KEY's data with VALUE (GHU, REPL), print "HELD", then wait
 *                   for its end (killed by the test, or a line on stdin: then terminate);
 *   read KEY:       read record KEY (GU), print its data, end normally.
 * Exits 1 with "FAIL ..." when a call fails. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    oliviadb_system *s = oliviadb_open("unused", 1);
    if (!s) { printf("FAIL open (%s)\n", oliviadb_last_error()); return 1; }
    oliviadb_program *p = oliviadb_schedule(s, "CLIPSB", OLIVIADB_RUNTIME_ASCII_BE);
    if (!p) { printf("FAIL schedule (%s)\n", oliviadb_last_error()); return 1; }
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    char gu[] = "GU  ", ghu[] = "GHU ", repl[] = "REPL", q[32], io[12];
    snprintf(q, sizeof q, "ROOT    (RK      = %.4s)", argv[2]);
    memset(io, ' ', sizeof io);
    if (strcmp(argv[1], "read") == 0) {
        int rc = CBLTDLI(gu, pcb, io, q, NULL);
        if (rc != 0) { printf("FAIL GU %d (%s)\n", rc, oliviadb_last_error()); return 1; }
        printf("%.12s\n", io);
        return oliviadb_terminate(p) == 0 ? 0 : 1;
    }
    if (argc < 4) return 2;
    int rc = CBLTDLI(ghu, pcb, io, q, NULL);
    if (rc != 0) { printf("FAIL GHU %d (%s)\n", rc, oliviadb_last_error()); return 1; }
    memcpy(io + 4, argv[3], strlen(argv[3]) < 8 ? strlen(argv[3]) : 8);
    rc = CBLTDLI(repl, pcb, io, NULL);
    if (rc != 0) { printf("FAIL REPL %d (%s)\n", rc, oliviadb_last_error()); return 1; }
    printf("HELD\n");
    fflush(stdout);
    char line[16];
    if (!fgets(line, sizeof line, stdin)) return 3;
    return oliviadb_terminate(p) == 0 ? 0 : 1;
}
