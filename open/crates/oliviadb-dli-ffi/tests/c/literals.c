/* SPDX-License-Identifier: Apache-2.0 */
/* Arguments a DL/I call only reads may be constants: a COBOL literal in CALL ... USING is in
 * read-only storage. Every such argument here lies at the end of a read-only page with an
 * inaccessible page after it, so a store into it, or a read past its documented length, ends
 * this program with a signal. Which arguments are read only, and their lengths: Application
 * Programming APIs, IMS 15.5, "CHKP (basic) call" (i/o area: the 8-byte checkpoint ID, an input
 * parameter), "CHKP (symbolic) call" (the same; i/o area length: "no longer used by IMS", any
 * valid address; the area lengths and areas: input), "XRST call" (i/o area: 14 bytes; i/o area
 * length: not used), "ISRT call", "REPL call", "DLET call" (i/o area: input), "SETS/SETU call",
 * "ROLS call" (token: input), "LOG call", "INIT call" (i/o area: input), and the SSAs of every
 * call. The areas those calls return data in (Get calls, XRST's areas) are checked too.
 * Runs in process, and unchanged in client mode. Prints "ok" and exits 0. usage: literals STORE */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static const char *DBD =
    "         DBD   NAME=LITDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=ROOT,PARENT=0,BYTES=12\n"
    "         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=LITDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=ROOT,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=LITPSB,CMPAT=YES\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)
#define STATUS(a, b) (((a) << 8) | (b))

/* n bytes that can only be read, with nothing readable after them. */
static void *lit(const void *bytes, size_t n) {
    size_t page = (size_t)sysconf(_SC_PAGESIZE);
    unsigned char *m = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (m == MAP_FAILED) { perror("mmap"); _exit(4); }
    memcpy(m + page - n, bytes, n);
    if (mprotect(m, page, PROT_READ) || mprotect(m + page, page, PROT_NONE)) { perror("mprotect"); _exit(4); }
    return m + page - n;
}
#define L(s) lit(s, sizeof(s) - 1)

/* Says which call is running: a signal leaves its name as the last line. */
static void step(const char *what) {
    printf("%s\n", what);
    fflush(stdout);
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s && oliviadb_define(s, DBD, strlen(DBD)) == 0 && oliviadb_define(s, PSB, strlen(PSB)) == 0, "define");
    oliviadb_program *p = oliviadb_schedule(s, "LITPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    if (!p) return 1;
    oliviadb_set_current(p);
    unsigned char *iopcb = oliviadb_pcb_address(p, 0), *pcb = oliviadb_pcb_address(p, 1);
    void *root = L("ROOT     "), *a001 = L("ROOT    (RK      = A001)"), *a002 = L("ROOT    (RK      = A002)");
    void *chkp = L("CHKP"), *ghu = L("GHU "), *gu = L("GU  ");
    char io[12];
    int rc;

    step("XRST, normal start");
    CHECK(CBLTDLI(L("XRST"), iopcb, L("ANY "), L("              "), NULL) == 0, "XRST with 14 blanks");

    step("ISRT");
    CHECK(CBLTDLI(L("ISRT"), pcb, L("A001AAAAAAAA"), root, NULL) == 0, "ISRT A001");
    CHECK(CBLTDLI(L("ISRT"), pcb, L("A002BBBBBBBB"), root, NULL) == 0, "ISRT A002");
    CHECK(CBLTDLI(L("ISRT"), pcb, L("A001AAAAAAAA"), root, NULL) == STATUS('I', 'I'), "a second A001: II");

    step("REPL");
    CHECK(CBLTDLI(ghu, pcb, io, a001, NULL) == 0 && memcmp(io, "A001AAAAAAAA", 12) == 0, "GHU A001 returns the segment");
    CHECK(CBLTDLI(L("REPL"), pcb, L("A001CCCCCCCC"), NULL) == 0, "REPL A001");
    CHECK(CBLTDLI(gu, pcb, io, a001, NULL) == 0 && memcmp(io, "A001CCCCCCCC", 12) == 0, "GU A001 returns the new data");

    step("DLET");
    CHECK(CBLTDLI(ghu, pcb, io, a002, NULL) == 0, "GHU A002");
    CHECK(CBLTDLI(L("DLET"), pcb, L("A002BBBBBBBB"), NULL) == 0, "DLET A002");
    memset(io, '#', 12);
    CHECK(CBLTDLI(gu, pcb, io, a002, NULL) == STATUS('G', 'E') && memcmp(io, "############", 12) == 0, "GU A002: GE, the I/O area is left alone");

    step("CHKP, basic");
    CHECK(CBLTDLI(chkp, iopcb, L("LIT00001"), NULL) == 0, "CHKP");

    /* The first argument of the symbolic form is any address: here the function code. */
    step("CHKP, symbolic");
    unsigned char eight[4] = {0, 0, 0, 8}, four[4] = {0, 0, 0, 4};
    CHECK(CBLTDLI(chkp, iopcb, chkp, L("LIT00002"), lit(eight, 4), L("COUNT=17"), lit(four, 4), L("NEXT"), NULL) == 0, "symbolic CHKP");
    /* The areas and their lengths are optional ("CHKP (symbolic) call", Parameters). */
    CHECK(CBLTDLI(chkp, iopcb, chkp, L("LIT00004"), NULL) == 0, "symbolic CHKP that saves no area");

    /* The batch region of this test has no log on disk: SETS, SETU and ROLS may answer AL. */
    step("SETS, SETU, ROLS");
    rc = CBLTDLI(L("SETS"), iopcb, L("\0\010\0\0DATA"), L("TOK1"), NULL);
    CHECK(rc >= 0, "SETS");
    CHECK(CBLTDLI(L("SETU"), iopcb, L("\0\010\0\0DATA"), L("TOK2"), NULL) >= 0, "SETU");
    unsigned char back[8] = {0, 8, 0, 0, '#', '#', '#', '#'};
    int rs = CBLTDLI(L("ROLS"), iopcb, back, L("TOK1"), NULL);
    CHECK(rs == rc && memcmp(back + 4, rc == 0 ? "DATA" : "####", 4) == 0, "ROLS returns the SETS data when SETS took it");

    step("INIT, LOG, ROLB");
    CHECK(CBLTDLI(L("INIT"), iopcb, L("\0\021\0\0STATUS GROUPA"), NULL) == 0, "INIT STATUS GROUPA");
    CHECK(CBLTDLI(L("LOG "), iopcb, L("\0\012\0\0\240RECOR"), NULL) >= 0, "LOG");
    CHECK(CBLTDLI(L("ROLB"), iopcb, L("            "), NULL) >= 0, "ROLB");

    /* The same with explicit lengths. */
    step("oliviadb_call");
    size_t ml = oliviadb_mask_len(p, 1), il = oliviadb_mask_len(p, 0);
    oliviadb_arg ins[2] = {{L("A003DDDDDDDD"), 12}, {root, 9}}, id[1] = {{L("LIT00003"), 8}};
    CHECK(oliviadb_call(p, 1, L("ISRT"), pcb, ml, ins, 2) == 0, "ISRT A003");
    CHECK(oliviadb_call(p, 0, chkp, iopcb, il, id, 1) == 0, "CHKP");

    if (oliviadb_is_remote(s)) {
        step("oliviadb_call_group");
        oliviadb_arg m1[2] = {{L("A004EEEEEEEE"), 12}, {root, 9}}, m2[2] = {{L("A005FFFFFFFF"), 12}, {root, 9}};
        oliviadb_group_call g[2] = {{{'I', 'S', 'R', 'T'}, m1, 2, NULL, 0}, {{'I', 'S', 'R', 'T'}, m2, 2, NULL, 0}};
        CHECK(oliviadb_call_group(p, 1, pcb, ml, g, 2) == 2 && g[0].status == 0 && g[1].status == 0, "a group of two ISRTs");
    }
    step("end");
    CHECK(oliviadb_terminate(p) == 0, "terminate");

    /* Extended restart: XRST does return data, in the areas the program names. */
    step("XRST, restart");
    p = oliviadb_schedule(s, "LITPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule again");
    if (!p) return 1;
    oliviadb_set_current(p);
    iopcb = oliviadb_pcb_address(p, 0);
    char count[8], next[4];
    CHECK(CBLTDLI(L("XRST"), iopcb, chkp, L("LIT00002      "), lit(eight, 4), count, lit(four, 4), next, NULL) == 0, "XRST LIT00002");
    CHECK(memcmp(count, "COUNT=17", 8) == 0 && memcmp(next, "NEXT", 4) == 0, "XRST restores the areas");
    CHECK(CBLTDLI(L("XRST"), iopcb, chkp, L("LIT00004      "), NULL) == 0, "XRST LIT00004, no areas");
    CHECK(oliviadb_terminate(p) == 0, "terminate again");
    oliviadb_close(s);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
