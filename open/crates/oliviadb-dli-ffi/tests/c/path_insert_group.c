/* SPDX-License-Identifier: Apache-2.0 */
/* Path inserts (command code D on the first SSA only) sent as call groups, then read back by a
 * GN loop, which a client reads ahead: every level of every path is stored under its parent
 * (IMS Application Programming APIs, "D command code"); a group is the same calls made one by
 * one (spec dli-programs.md 3.6, 3.7). Client mode only. Prints "ok" and exits 0 when every
 * check holds. */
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

/* The path of record n: its root, child and grandchild, 8 bytes each. */
static void record(char *io, int n) { snprintf(io, 25, "A%03daaaaB%03dbbbbC%03dcccc", n, n, n); }

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s != NULL, "open");
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0, "define DBD");
    CHECK(oliviadb_define(s, PSB, strlen(PSB)) == 0, "define PSB");
    oliviadb_program *p = oliviadb_schedule(s, "PATHPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    CHECK(oliviadb_is_remote(s), "client mode");
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    size_t ml = oliviadb_mask_len(p, 1);
    char s1[] = "S01     *D ", s2[] = "S02      ", s3[] = "S03      ";
    char io[13][32];
    oliviadb_arg args[13][4];
    for (int n = 1; n <= 12; n++) {
        record(io[n], n);
        args[n][0] = (oliviadb_arg){io[n], 24};
        args[n][1] = (oliviadb_arg){s1, 11};
        args[n][2] = (oliviadb_arg){s2, 9};
        args[n][3] = (oliviadb_arg){s3, 9};
    }
    oliviadb_group_call g[8];
    for (int k = 0; k < 8; k++) g[k] = (oliviadb_group_call){{'I', 'S', 'R', 'T'}, args[k + 1], 4, NULL, 0};
    CHECK(oliviadb_call_group(p, 1, pcb, ml, g, 8) == 8, "a group of path inserts");
    for (int k = 0; k < 8; k++) CHECK(g[k].status == 0, "a member of the group");
    for (int k = 0; k < 4; k++) g[k] = (oliviadb_group_call){{'I', 'S', 'R', 'T'}, args[k + 9], 4, NULL, 0};
    int committed = 0;
    CHECK(oliviadb_call_group_sync(p, 1, pcb, ml, g, 4, &committed) == 4 && committed == 1, "a group closed by a commit point");
    CHECK(oliviadb_terminate(p) == 0, "terminate");
    p = oliviadb_schedule(s, "PATHPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule again");
    oliviadb_set_current(p);
    pcb = oliviadb_pcb_address(p, 1);
    char gn[] = "GN  ", out[64];
    const char *names[] = {"S01     ", "S02     ", "S03     "};
    for (int n = 1; n <= 12; n++) {
        char want[32];
        record(want, n);
        for (int l = 0; l < 3; l++) {
            CBLTDLI(gn, pcb, out, NULL);
            CHECK((pcb[10] == ' ' || pcb[10] == 'G') && memcmp(out, want + 8 * l, 8) == 0 && memcmp(pcb + 20, names[l], 8) == 0, "GN");
        }
    }
    CBLTDLI(gn, pcb, out, NULL);
    CHECK(memcmp(pcb + 10, "GB", 2) == 0, "nothing else is stored");
    CHECK(oliviadb_terminate(p) == 0, "terminate again");
    oliviadb_close(s);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
