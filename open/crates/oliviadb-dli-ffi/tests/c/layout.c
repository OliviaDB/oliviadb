/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* C ABI 16, oliviadb_call_layout (spec/dli-programs.md 2.1 and 3.5): a host gives the layout
 * of the I/O area it compiled from a copybook, with the copybook's text, before a call. Run
 * in process (argv[1] a store directory) and in client mode (OLIVIADB_DLI_SERVER), the same
 * program: the layout's number (1, the registry's first; the same number when given again),
 * refusals of a PCB the PSB does not have and of a segment the database does not have, then
 * three inserts: with the layout given before each of the first two (the second time it is
 * already registered) and none before the third. The harness reads the stored version
 * headers and the registry afterwards. Prints "ok" and exits 0 when every check holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <string.h>

static const char *DBD =
    "         DBD   NAME=LAYDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=ACCT,PARENT=0,BYTES=16\n"
    "         FIELD NAME=(ACCTNO,SEQ,U),BYTES=6,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=LAYDB,PROCOPT=A,KEYLEN=6\n"
    "         SENSEG NAME=ACCT,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=LAYPSB\n         END\n";
/* The layout of ACCT-REC below; its source carries the copybook's text. */
static const char *LAYOUT =
    "{\"fields\":[{\"encoding\":\"char(819)\",\"length\":6,\"name\":\"ACCTNO\",\"number\":1,\"offset\":0},"
    "{\"encoding\":\"char(819)\",\"length\":10,\"name\":\"BAL\",\"number\":2,\"offset\":6}],"
    "\"length\":16,\"node_type\":\"ACCT\",\"source\":{\"kind\":\"copybook\",\"name\":\"ACCTREC\","
    "\"text\":\"       01 ACCT-REC.\\n          05 ACCTNO PIC X(6).\\n          05 BAL    PIC X(10).\\n\"},"
    "\"variants\":[]}";
static const char *NOSEG =
    "{\"fields\":[],\"length\":4,\"node_type\":\"NOSUCH\",\"variants\":[]}";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s != NULL, "open");
    if (!s) return 1;
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0 && oliviadb_define(s, PSB, strlen(PSB)) == 0, "define");
    oliviadb_program *p = oliviadb_schedule(s, "LAYPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    if (!p) return 1;
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    char isrt[] = "ISRT", seg[] = "ACCT     ";
    CHECK(oliviadb_call_layout(p, 1, LAYOUT, strlen(LAYOUT), -1) == 1, "the first layout is number 1");
    CHECK(oliviadb_call_layout(p, 2, LAYOUT, strlen(LAYOUT), -1) == -1, "no PCB 2");
    CHECK(oliviadb_call_layout(p, 1, NOSEG, strlen(NOSEG), -1) == -1, "no segment NOSUCH");
    char io1[] = "A00001100       ";
    CHECK(CBLTDLI(isrt, pcb, io1, seg, NULL) == 0, "ISRT 1");
    CHECK(oliviadb_call_layout(p, 1, LAYOUT, strlen(LAYOUT), -1) == 1, "the same layout, the same number");
    char io2[] = "A00002200       ";
    CHECK(CBLTDLI(isrt, pcb, io2, seg, NULL) == 0, "ISRT 2");
    char io3[] = "A00003300       ";
    CHECK(CBLTDLI(isrt, pcb, io3, seg, NULL) == 0, "ISRT 3");
    CHECK(oliviadb_terminate(p) == 0, "terminate");
    oliviadb_close(s);
    if (fails == 0) printf("ok\n");
    return fails ? 1 : 0;
}
