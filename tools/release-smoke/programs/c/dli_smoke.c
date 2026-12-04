/* SPDX-License-Identifier: Apache-2.0
 * Release smoke: liboliviadb_dli and oliviadb_dli.h from the GitHub Release archive, the DL/I
 * calls ISRT, GU, GN, GHU, REPL, DLET through CBLTDLI on the DL/I quickstart's PARTDB/PARTPSB.
 * In process (a store directory), or through a server when OLIVIADB_DLI_SERVER is set (C ABI
 * 14 client mode: oliviadb_open's directory is then not used). Expected status codes: IMS
 * Messages and Codes, DL/I status codes (blank: success; GE: not found; GB: end of database),
 * as the DL/I quickstart page states them.
 * usage: dli_smoke <store directory> <library directory> <part number prefix, 2 chars> */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "oliviadb_dli.h"

static unsigned char *pcb;
static int failed;

static void expect(const char *what, const char *want) {
    char got[3] = {0};
    memcpy(got, pcb + 10, 2); /* the PCB's status code */
    int ok = memcmp(got, want, 2) == 0;
    printf("%s c-dli: %s status '%s'\n", ok ? "ok  " : "FAIL", what, got);
    if (!ok) failed = 1;
}

int main(int argc, char **argv) {
    if (argc < 4) return 2;
    oliviadb_system *sys = oliviadb_open(argv[1], 1);
    if (!sys || oliviadb_load_library(sys, argv[2]) != 0) {
        fprintf(stderr, "open: %s\n", oliviadb_last_error());
        return 1;
    }
    printf("ok   c-dli: abi %d, remote %d\n", oliviadb_abi_version(), oliviadb_is_remote(sys));
    oliviadb_program *prog = oliviadb_schedule(sys, "PARTPSB", OLIVIADB_RUNTIME_ASCII_LE);
    if (!prog) {
        fprintf(stderr, "schedule: %s\n", oliviadb_last_error());
        return 1;
    }
    oliviadb_set_current(prog);
    pcb = oliviadb_pcb_address(prog, 1);
    char io[21] = {0}, q[40], k1[7], k2[7];
    snprintf(k1, sizeof k1, "%.2s0001", argv[3]);
    snprintf(k2, sizeof k2, "%.2s0002", argv[3]);

    snprintf(io, sizeof io, "%-6s%-14s", k1, "BOLT");
    oliviadb_set_argc(4);
    CBLTDLI("ISRT", pcb, io, "PART     ");
    expect("ISRT part 1", "  ");
    snprintf(io, sizeof io, "%-6s%-14s", k2, "NUT");
    oliviadb_set_argc(4);
    CBLTDLI("ISRT", pcb, io, "PART     ");
    expect("ISRT part 2", "  ");
    oliviadb_set_argc(4);
    CBLTDLI("ISRT", pcb, io, "PART     ");
    expect("ISRT of an existing part -> II", "II");

    snprintf(q, sizeof q, "PART    (PARTNO  = %s)", k1);
    memset(io, ' ', 20);
    oliviadb_set_argc(4);
    CBLTDLI("GU  ", pcb, io, q);
    expect("GU part 1", "  ");
    if (memcmp(io, k1, 6) != 0 || memcmp(io + 6, "BOLT", 4) != 0) {
        printf("FAIL c-dli: GU read '%.20s'\n", io);
        failed = 1;
    }
    oliviadb_set_argc(3);
    CBLTDLI("GN  ", pcb, io);
    expect("GN the next part", "  ");
    if (memcmp(io, k2, 6) != 0) {
        printf("FAIL c-dli: GN read '%.20s'\n", io);
        failed = 1;
    }

    snprintf(q, sizeof q, "PART    (PARTNO  = %s)", k2);
    oliviadb_set_argc(4);
    CBLTDLI("GHU ", pcb, io, q);
    expect("GHU part 2", "  ");
    memcpy(io + 6, "HEX NUT       ", 14);
    oliviadb_set_argc(3);
    CBLTDLI("REPL", pcb, io);
    expect("REPL part 2", "  ");
    memset(io, ' ', 20);
    oliviadb_set_argc(4);
    CBLTDLI("GU  ", pcb, io, q);
    if (memcmp(io + 6, "HEX NUT", 7) != 0) {
        printf("FAIL c-dli: REPL not read back: '%.20s'\n", io);
        failed = 1;
    }

    snprintf(q, sizeof q, "PART    (PARTNO  = %s)", k1);
    oliviadb_set_argc(4);
    CBLTDLI("GHU ", pcb, io, q);
    oliviadb_set_argc(3);
    CBLTDLI("DLET", pcb, io);
    expect("DLET part 1", "  ");
    oliviadb_set_argc(4);
    CBLTDLI("GU  ", pcb, io, q);
    expect("GU of the deleted part -> GE", "GE");

    if (oliviadb_terminate(prog) != 0) {
        printf("FAIL c-dli: terminate: %s\n", oliviadb_last_error());
        failed = 1;
    }
    oliviadb_close(sys);
    printf("%s c-dli\n", failed ? "FAIL" : "PASS");
    return failed;
}
