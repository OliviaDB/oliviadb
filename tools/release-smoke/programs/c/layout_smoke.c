/* SPDX-License-Identifier: Apache-2.0
 * Release smoke: a call site's layout (C ABI 16, oliviadb_call_layout) from the GitHub Release
 * archive's liboliviadb_dli and oliviadb_dli.h, on the DL/I quickstart's PARTDB/PARTPSB, in
 * process or through a server (OLIVIADB_DLI_SERVER set: C ABI 14 client mode).
 * Expected, as docs/integration.md "C ABI version 16" and oliviadb_dli.h state it: the result
 * is the layout's number, or -1 with oliviadb_last_error() for a segment the database does not
 * have; the same layout keeps its number; the next ISRT of the segment records it. smoke.sh
 * then reads the registry with `oliviadb layouts list` (docs/layouts.md).
 * usage: layout_smoke <store directory> <library directory> <part number prefix, 2 chars> */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "oliviadb_dli.h"

static int failed;

static void check(int ok, const char *what) {
    printf("%s c-layout: %s\n", ok ? "ok  " : "FAIL", what);
    if (!ok) failed = 1;
}

static const char *part =
    "{\"node_type\": \"PART\", \"length\": 20, \"fields\": ["
    "{\"number\": 1, \"name\": \"PARTNO\", \"offset\": 0, \"length\": 6, \"encoding\": \"char(1208)\"},"
    "{\"number\": 2, \"name\": \"DESC\", \"offset\": 6, \"length\": 14, \"encoding\": \"char(1208)\"}],"
    " \"source\": {\"kind\": \"copybook\", \"name\": \"PARTREC\", \"text\":"
    " \"       01  PART-REC.\\n           05  PARTNO  PIC X(6).\\n           05  DESC    PIC X(14).\\n\"}}";

static const char *nosuch =
    "{\"node_type\": \"NOSUCH\", \"length\": 6, \"fields\": ["
    "{\"number\": 1, \"name\": \"K\", \"offset\": 0, \"length\": 6, \"encoding\": \"char(1208)\"}],"
    " \"source\": {\"kind\": \"copybook\", \"name\": \"NOSUCH\", \"text\": \"       01  N  PIC X(6).\\n\"}}";

int main(int argc, char **argv) {
    if (argc < 4) return 2;
    oliviadb_system *sys = oliviadb_open(argv[1], 1);
    if (!sys || oliviadb_load_library(sys, argv[2]) != 0) {
        fprintf(stderr, "open: %s\n", oliviadb_last_error());
        return 1;
    }
    check(oliviadb_abi_version() >= 16, "C ABI 16 or later");
    oliviadb_program *prog = oliviadb_schedule(sys, "PARTPSB", OLIVIADB_RUNTIME_ASCII_LE);
    if (!prog) {
        fprintf(stderr, "schedule: %s\n", oliviadb_last_error());
        return 1;
    }
    oliviadb_set_current(prog);
    unsigned char *pcb = oliviadb_pcb_address(prog, 1);

    int64_t n = oliviadb_call_layout(prog, 1, part, strlen(part), -1);
    if (n < 0) fprintf(stderr, "call_layout: %s\n", oliviadb_last_error());
    check(n >= 0, "the layout of PART registered, its number returned");
    check(oliviadb_call_layout(prog, 1, part, strlen(part), -1) == n, "the same layout keeps its number");
    int64_t bad = oliviadb_call_layout(prog, 1, nosuch, strlen(nosuch), -1);
    const char *msg = bad == -1 ? oliviadb_last_error() : NULL;
    check(bad == -1 && msg && *msg, "a segment the database does not have: -1 and a message");

    /* The next ISRT of PART records the layout. */
    char io[21];
    snprintf(io, sizeof io, "%.2s0001%-14s", argv[3], "WASHER");
    oliviadb_set_argc(4);
    CBLTDLI("ISRT", pcb, io, "PART     ");
    check(memcmp(pcb + 10, "  ", 2) == 0, "ISRT of PART after the layout: blank status");

    if (oliviadb_terminate(prog) != 0) {
        printf("FAIL c-layout: terminate: %s\n", oliviadb_last_error());
        failed = 1;
    }
    oliviadb_close(sys);
    printf("%s c-layout\n", failed ? "FAIL" : "PASS");
    return failed;
}
