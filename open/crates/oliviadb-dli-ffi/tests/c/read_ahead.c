/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* GN calls through a DL/I server that runs them ahead of the program (spec/dli-programs.md
 * 3.6). Run in client mode only (c_abi_client.rs). Every expectation comes from the data
 * loaded here and the manuals' rules, never from an earlier answer:
 *   - a GN qualified on the root type returns the roots in key sequence, GB after the last
 *     (Application Programming APIs, SC19-3647-04, "GN/GHN call", PDF p.29; Messages and
 *     Codes, Volume 4, GC19-4243-03, "GB", PDF p.146);
 *   - a program sees its own updates, also through another PCB, at once;
 *   - program isolation: a record another program updated is read only after that
 *     program's commit point, with the committed data (IMS 15 Database Administration,
 *     SC27-6784-00, chapter 15, "Locking to provide program isolation", PDF p.191);
 *   - a program holds a lock only on the record it is on: "If no updates are performed, the
 *     lock is released when the application moves to another database record"
 *     (Application Programming, IMS 15.1, "Preventing a program from updating data:
 *     processing options"), so another program updates a record the reader's calls have
 *     not reached without waiting for the reader (this program is one thread: a wait would
 *     never end).
 * Prints "ok" and exits 0 when every check holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *DBD =
    "         DBD   NAME=RADB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=CUST,PARENT=0,BYTES=16\n"
    "         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n"
    "         FIELD NAME=CNAME,BYTES=10,START=7,TYPE=C\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=RADB,PROCOPT=A,KEYLEN=6\n"
    "         SENSEG NAME=CUST,PARENT=0\n"
    "         PCB   TYPE=DB,DBDNAME=RADB,PROCOPT=A,KEYLEN=6\n"
    "         SENSEG NAME=CUST,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=RAPSB,CMPAT=YES\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

static char isrt[] = "ISRT", gn[] = "GN  ", ghu[] = "GHU ", repl[] = "REPL", gu[] = "GU  ";
static char cust[] = "CUST     ";
static const int GB = ('G' << 8) | 'B';

/* GN on the root type into io: the status. */
static oliviadb_program *cur;
static int next(unsigned char *pcb, char *io) {
    oliviadb_set_current(cur);
    memset(io, ' ', 16);
    return CBLTDLI(gn, pcb, io, cust, NULL);
}

/* GHU and REPL of customer `no` with name `name`. */
static void rename_cust(oliviadb_program *prog, unsigned char *pcb, const char *no, const char *name) {
    char q[32], io[16];
    oliviadb_set_current(prog);
    snprintf(q, sizeof q, "CUST    (CUSTNO  = %s)", no);
    CHECK(CBLTDLI(ghu, pcb, io, q, NULL) == 0, "GHU");
    memcpy(io + 6, name, 10);
    CHECK(CBLTDLI(repl, pcb, io, NULL) == 0, "REPL");
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s != NULL, "open");
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0, "define DBD");
    CHECK(oliviadb_define(s, PSB, strlen(PSB)) == 0, "define PSB");

    /* Six customers C00001..C00006, named ONE..SIX. */
    oliviadb_program *p = oliviadb_schedule(s, "RAPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule load");
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    const char *names[] = {"ONE       ", "TWO       ", "THREE     ", "FOUR      ", "FIVE      ", "SIX       "};
    char io[16];
    for (int i = 0; i < 6; i++) {
        snprintf(io, sizeof io, "C0000%d", i + 1);
        memcpy(io + 6, names[i], 10);
        CHECK(CBLTDLI(isrt, pcb, io, cust, NULL) == 0, "load customer");
    }
    CHECK(oliviadb_terminate(p) == 0, "end load");

    /* 1. A sweep: every root in key sequence, then GB. */
    p = oliviadb_schedule(s, "RAPSB", OLIVIADB_RUNTIME_ASCII_BE);
    cur = p;
    pcb = oliviadb_pcb_address(p, 1);
    for (int i = 0; i < 6; i++) {
        char want[7];
        snprintf(want, sizeof want, "C0000%d", i + 1);
        CHECK(next(pcb, io) == 0 && memcmp(io, want, 6) == 0 && memcmp(io + 6, names[i], 10) == 0, "sweep: the next root");
        CHECK(memcmp(pcb + 36, want, 6) == 0, "sweep: key feedback");
    }
    CHECK(next(pcb, io) == GB, "sweep: GB after the last root");
    CHECK(oliviadb_terminate(p) == 0, "end sweep");

    /* 2. The program's own update through its second PCB, between two GNs on the first:
     * the GN after it returns the updated data. */
    p = oliviadb_schedule(s, "RAPSB", OLIVIADB_RUNTIME_ASCII_BE);
    cur = p;
    pcb = oliviadb_pcb_address(p, 1);
    unsigned char *pcb2 = oliviadb_pcb_address(p, 2);
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00001", 6) == 0, "own: C00001");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00002", 6) == 0, "own: C00002");
    rename_cust(p, pcb2, "C00003", "THIRD     ");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00003THIRD     ", 16) == 0, "own: C00003 as the program updated it");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00004FOUR      ", 16) == 0, "own: C00004");
    /* Its own update through the same PCB, then the sweep goes on from there. */
    rename_cust(p, pcb, "C00005", "FIFTH     ");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00006SIX       ", 16) == 0, "own: C00006 after the GHU of C00005");
    {
        char q[] = "CUST    (CUSTNO  = C00005)";
        oliviadb_set_current(p);
        CHECK(CBLTDLI(gu, pcb, io, q, NULL) == 0 && memcmp(io, "C00005FIFTH     ", 16) == 0, "own: C00005 as the program updated it");
    }
    CHECK(oliviadb_terminate(p) == 0, "end own");

    /* 3. Another program's update of C00004, not yet committed: the reader gets C00001 to
     * C00003, then, after the writer's commit point, C00004 as the writer committed it. */
    oliviadb_system *s2 = oliviadb_open(argv[1], 1);
    CHECK(s2 != NULL, "open a second connection");
    oliviadb_program *w = oliviadb_schedule(s2, "RAPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(w != NULL, "schedule writer");
    rename_cust(w, oliviadb_pcb_address(w, 1), "C00004", "CHANGED   ");
    p = oliviadb_schedule(s, "RAPSB", OLIVIADB_RUNTIME_ASCII_BE);
    cur = p;
    pcb = oliviadb_pcb_address(p, 1);
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00001", 6) == 0, "other: C00001");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00002", 6) == 0, "other: C00002");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00003THIRD     ", 16) == 0, "other: C00003");
    CHECK(oliviadb_sync(w) == 0, "writer's commit point");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00004CHANGED   ", 16) == 0, "other: C00004 as the writer committed it");
    CHECK(oliviadb_terminate(w) == 0, "end writer");
    CHECK(oliviadb_terminate(p) == 0, "end reader");

    /* 4. The reader is on C00002 (its calls run ahead further); the writer updates C00005
     * and commits while the reader makes no call; the reader then reads C00005 as the writer
     * committed it. */
    p = oliviadb_schedule(s, "RAPSB", OLIVIADB_RUNTIME_ASCII_BE);
    cur = p;
    pcb = oliviadb_pcb_address(p, 1);
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00001", 6) == 0, "ahead: C00001");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00002", 6) == 0, "ahead: C00002");
    w = oliviadb_schedule(s2, "RAPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(w != NULL, "schedule writer 2");
    rename_cust(w, oliviadb_pcb_address(w, 1), "C00005", "UPDATED   ");
    CHECK(oliviadb_terminate(w) == 0, "end writer 2");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00003THIRD     ", 16) == 0, "ahead: C00003");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00004CHANGED   ", 16) == 0, "ahead: C00004");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00005UPDATED   ", 16) == 0, "ahead: C00005 as the writer committed it");
    CHECK(next(pcb, io) == 0 && memcmp(io, "C00006SIX       ", 16) == 0, "ahead: C00006");
    CHECK(next(pcb, io) == GB, "ahead: GB");
    CHECK(oliviadb_terminate(p) == 0, "end reader 2");
    oliviadb_close(s2);
    oliviadb_close(s);
    if (fails == 0) printf("ok\n");
    return fails ? 1 : 0;
}
