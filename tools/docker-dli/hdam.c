/* SPDX-License-Identifier: Apache-2.0
 * A DL/I program for tools/docker-test.sh, run through the image's server (client mode:
 * OLIVIADB_DLI_SERVER, OLIVIADB_DLI_KEY): ISRT three roots of the HDAM database HDB (lib/hdb.dbd,
 * randomizing module DFSHDC40, which the server serves as OLIVIADB_DLI_RANDOMIZERS says), GU one
 * of them, then GN to the end of the database, and commit. Prints each call and its status.
 * usage: hdam <library directory> (the server's library, as client mode checks) */
#include <stdio.h>
#include <string.h>
#include "oliviadb_dli.h"

static char *status(unsigned char *pcb) {
    static char s[3];
    memcpy(s, pcb + 10, 2);
    return s;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *sys = oliviadb_open("unused", 1);
    if (!sys || oliviadb_load_library(sys, argv[1]) != 0) {
        fprintf(stderr, "%s\n", oliviadb_last_error());
        return 1;
    }
    oliviadb_program *prog = oliviadb_schedule(sys, "HPSB", OLIVIADB_RUNTIME_ASCII_LE);
    if (!prog) {
        fprintf(stderr, "%s\n", oliviadb_last_error());
        return 1;
    }
    oliviadb_set_current(prog);
    unsigned char *pcb = oliviadb_pcb_address(prog, 1);
    char io[13];
    const char *roots[] = {"K001ALPHA   ", "K002BETA    ", "K003GAMMA   "};
    for (int i = 0; i < 3; i++) {
        memcpy(io, roots[i], 12);
        oliviadb_set_argc(4);
        CBLTDLI("ISRT", pcb, io, "ROOT     ");
        printf("ISRT %.4s %s\n", roots[i], status(pcb));
    }
    oliviadb_set_argc(4);
    CBLTDLI("GU  ", pcb, io, "ROOT    (RK      = K002)");
    io[12] = 0;
    printf("GU   %s %s\n", status(pcb), io);
    oliviadb_set_argc(4);
    CBLTDLI("GU  ", pcb, io, "ROOT     ");
    while (memcmp(status(pcb), "  ", 2) == 0) {
        io[12] = 0;
        printf("ROOT %s\n", io);
        oliviadb_set_argc(3);
        CBLTDLI("GN  ", pcb, io);
    }
    printf("GN   %s\n", status(pcb));
    int rc = oliviadb_terminate(prog);
    oliviadb_close(sys);
    return rc == 0 ? 0 : 1;
}
