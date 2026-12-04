/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* C ABI 14, client mode (spec/dli-programs.md, section 2): a system bound to a DL/I server
 * with oliviadb_connect. The definitions are checked against the server's library; local
 * engine functions fail; calls run in the server; a connection that ends gives OLIVIADB_LOST
 * and oliviadb_outcome answers for the last commit point. The harness (c_abi_client.rs)
 * serves the store and stops the server when this program prints "STOP?" and reads a line.
 * argv: the server's address, the API key. Prints "ok" and exits 0 when every check holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *DBD =
    "         DBD   NAME=CLIDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=ROOT,PARENT=0,BYTES=12\n"
    "         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=CLIDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=ROOT,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=CLIPSB,CMPAT=YES\n         END\n";
/* The same DBD with another segment length: another source. */
static const char *OTHER =
    "         DBD   NAME=CLIDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=ROOT,PARENT=0,BYTES=16\n"
    "         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

static void wait_line(const char *what) {
    char line[64];
    printf("%s\n", what);
    fflush(stdout);
    if (!fgets(line, sizeof line, stdin)) exit(3);
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    char opts[256];
    snprintf(opts, sizeof opts, "{\"key\": \"%s\"}", argv[2]);
    CHECK(oliviadb_connect(argv[1], "{\"key\": \"wrong\"}") == NULL, "a refused credential fails the connect");
    CHECK(oliviadb_connect(argv[1], "{\"colour\": \"x\"}") == NULL, "an unknown option fails the connect");
    oliviadb_system *s = oliviadb_connect(argv[1], opts);
    CHECK(s != NULL && oliviadb_is_remote(s) == 1, "connect");
    if (!s) return 1;
    CHECK(oliviadb_abi_version() == 14, "ABI version 14");
    /* The definitions: the server's are accepted, another source of the same DBD is not. */
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0 && oliviadb_define(s, PSB, strlen(PSB)) == 0, "the server's definitions");
    CHECK(oliviadb_define(s, OTHER, strlen(OTHER)) == -1 && strstr(oliviadb_last_error(), "CLIDB") != NULL, "another source of CLIDB refused");
    /* Local engine functions fail in client mode. */
    CHECK(oliviadb_map_database(s, "CLIDB", "/tmp/x") == -1 && strstr(oliviadb_last_error(), "client mode") != NULL, "map_database refused");

    oliviadb_program *p = oliviadb_schedule(s, "CLIPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL && oliviadb_pcb_count(p) == 2, "schedule");
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1), *iopcb = oliviadb_pcb_address(p, 0);
    char isrt[] = "ISRT", gu[] = "GU  ", chkp[] = "CHKP", root[] = "ROOT     ";
    char io[12];
    memcpy(io, "K001AAAAAAAA", 12);
    CHECK(CBLTDLI(isrt, pcb, io, root, NULL) == 0, "ISRT K001");
    /* A basic checkpoint: a commit point with the session's sequence number. */
    char id[14] = "CK000001     ";
    CHECK(CBLTDLI(chkp, iopcb, id, NULL) == 0, "CHKP");
    memcpy(io, "K002BBBBBBBB", 12);
    CHECK(CBLTDLI(isrt, pcb, io, root, NULL) == 0, "ISRT K002, not committed");
    char q[] = "ROOT    (RK      = K001)";
    memset(io, 0, sizeof io);
    CHECK(CBLTDLI(gu, pcb, io, q, NULL) == 0 && memcmp(io, "K001AAAAAAAA", 12) == 0 && memcmp(pcb + 36, "K001", 4) == 0, "GU K001");

    /* The server goes away: the next call answers OLIVIADB_LOST; the checkpoint committed. */
    wait_line("STOP?");
    CHECK(CBLTDLI(gu, pcb, io, q, NULL) == OLIVIADB_LOST, "OLIVIADB_LOST");
    wait_line("STARTED?");
    CHECK(oliviadb_outcome(s) == 1, "the last commit point committed");
    oliviadb_abort(p);
    /* After the restart K001 is there and K002, never committed, is not. */
    p = oliviadb_schedule(s, "CLIPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule again");
    oliviadb_set_current(p);
    pcb = oliviadb_pcb_address(p, 1);
    CHECK(CBLTDLI(gu, pcb, io, q, NULL) == 0, "K001 committed");
    char q2[] = "ROOT    (RK      = K002)";
    CHECK(CBLTDLI(gu, pcb, io, q2, NULL) == (('G' << 8) | 'E'), "K002 backed out");
    CHECK(oliviadb_terminate(p) == 0, "terminate");
    oliviadb_close(s);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
