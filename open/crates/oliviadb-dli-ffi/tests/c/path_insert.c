/* SPDX-License-Identifier: Apache-2.0 */
/* ISRT with command code D on the first SSA only inserts every segment of the path (IMS
 * Application Programming APIs, "D command code"), and each comes back under its parent. Run
 * in process and in client mode. Data in ASCII, big-endian. Prints "ok" and exits 0 when
 * every check holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <string.h>

static const char *DBD =
    "         DBD   NAME=PATHDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=S01,PARENT=0,BYTES=8\n"
    "         FIELD NAME=(K01,SEQ,U),BYTES=4,START=1\n"
    "         SEGM  NAME=S02,PARENT=S01,BYTES=8\n"
    "         FIELD NAME=(K02,SEQ,U),BYTES=4,START=1\n"
    "         SEGM  NAME=S03,PARENT=S02,BYTES=8\n"
    "         FIELD NAME=(K03,SEQ,U),BYTES=4,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=PATHDB,PROCOPT=AP,KEYLEN=12\n"
    "         SENSEG NAME=S01,PARENT=0\n         SENSEG NAME=S02,PARENT=S01\n"
    "         SENSEG NAME=S03,PARENT=S02\n"
    "         PSBGEN LANG=COBOL,PSBNAME=PATHPSB,CMPAT=YES\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s != NULL, "open");
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0, "define DBD");
    CHECK(oliviadb_define(s, PSB, strlen(PSB)) == 0, "define PSB");
    oliviadb_program *p = oliviadb_schedule(s, "PATHPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    char isrt[] = "ISRT", gn[] = "GN  ";
    char s1[] = "S01     *D ", s2[] = "S02      ", s3[] = "S03      ";
    char io[64];
    memcpy(io, "A001aaaaB002bbbbC003cccc", 24);
    CHECK(CBLTDLI(isrt, pcb, io, s1, s2, s3, NULL) == 0, "path insert");
    const char *want[] = {"A001aaaa", "B002bbbb", "C003cccc"};
    const char *names[] = {"S01     ", "S02     ", "S03     "};
    /* A qualified GU of the lowest segment by its whole path. */
    char gu[] = "GU  ", q1[] = "S01     (K01     = A001)", q2[] = "S02     (K02     = B002)", q3[] = "S03     (K03     = C003)";
    CHECK(CBLTDLI(gu, pcb, io, q1, q2, q3, NULL) == 0 && memcmp(io, want[2], 8) == 0, "GU of the third level");
    CHECK(CBLTDLI(gu, pcb, io, q1, NULL) == 0 && memcmp(io, want[0], 8) == 0, "GU of the root");
    for (int i = 1; i < 3; i++) {
        int rc = CBLTDLI(gn, pcb, io, NULL);
        CHECK(rc == 0 && memcmp(io, want[i], 8) == 0 && memcmp(pcb + 20, names[i], 8) == 0, "GN");
    }
    CHECK(oliviadb_terminate(p) == 0, "terminate");
    oliviadb_close(s);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
