/* SPDX-License-Identifier: Apache-2.0 */
/* The Q command code and DEQ through the C ABI (OliviaDB/oliviadb#1170), in process and in
 * client mode. Expected: IMS 15.5, Application Programming APIs, "Q command code" and "DEQ
 * call"; Messages and Codes, abend U0779. Arguments: the store, then the phase: "online",
 * "batch" (oliviadb_set_online not said: Q is ignored), "hold" (reserve P001, print "held"
 * and sleep until killed) or "take" (get P001 for update, waiting for it). Prints "ok" and
 * exits 0 when every check holds. A call that waits returns -3 in process; in client mode
 * it is answered when it is granted, so there B has a thread of its own. */
#include "oliviadb_dli.h"
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static const char *DBD =
    "         DBD   NAME=QPARTDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=PART,PARENT=0,BYTES=32\n"
    "         FIELD NAME=(PARTKEY,SEQ,U),BYTES=8,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=QPARTDB,PROCOPT=A,KEYLEN=8\n"
    "         SENSEG NAME=PART,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=QPARTPSB,CMPAT=YES,MAXQ=2\n         END\n";

#define WAITS (-3)
#define ABENDED (-2)
#define ONE "PART    (PARTKEY  =P0000001)"
#define ONE_QB "PART    *QB(PARTKEY  =P0000001)"
#define ONE_QA "PART    *QA(PARTKEY  =P0000001)"
#define TWO "PART    (PARTKEY  =P0000002)"

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

/* One call on PCB pcb (0: the I/O PCB) with the I/O area and at most one SSA. */
static int call(oliviadb_program *p, int pcb, const char *func, char *area, size_t len, const char *ssa) {
    char s[64];
    oliviadb_arg args[2] = {{area, len}};
    int n = 1;
    if (ssa) { strcpy(s, ssa); args[1].ptr = s; args[1].len = strlen(s); n = 2; }
    return oliviadb_call(p, pcb, func, NULL, 0, args, n);
}

/* B's get-hold of P001 that has to wait: made again in process, a thread in client mode. */
static struct { oliviadb_program *p; int remote, rc; volatile int done; pthread_t t; char area[64]; } w;

static void *wait_call(void *arg) {
    (void)arg;
    w.rc = call(w.p, 1, "GHU ", w.area, 32, ONE);
    w.done = 1;
    return NULL;
}

/* Whether it still waits. */
static int waits(void) {
    if (!w.remote) return call(w.p, 1, "GHU ", w.area, 32, ONE) == WAITS;
    usleep(500000);
    return !w.done;
}

static int start_waiting(oliviadb_program *p, int remote) {
    w.p = p;
    w.remote = remote;
    w.done = 0;
    if (remote && pthread_create(&w.t, NULL, wait_call, NULL) != 0) return 0;
    return waits();
}

/* Its return value once nothing stops it. */
static int granted(void) {
    if (!w.remote) return call(w.p, 1, "GHU ", w.area, 32, ONE);
    pthread_join(w.t, NULL);
    return w.rc;
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    const char *phase = argv[2];
    int online = strcmp(phase, "batch") != 0;
    alarm(120); /* a call that is never granted ends the run */
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s != NULL, "open");
    if (!s) return 1;
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0, "define DBD");
    CHECK(oliviadb_define(s, PSB, strlen(PSB)) == 0, "define PSB");
    CHECK(oliviadb_set_online(s, online) == 0, "set online");
    char area[64], class_a[1] = {'A'}, class_b[1] = {'B'};
    oliviadb_program *a = oliviadb_schedule(s, "QPARTPSB", OLIVIADB_RUNTIME_ASCII_LE);
    CHECK(a != NULL, "schedule A");
    if (!a) return 1;
    snprintf(area, sizeof area, "P0000001%-24s", "BOLT");
    int rc = call(a, 1, "ISRT", area, 32, "PART     ");
    CHECK(rc == 0 || rc == (('I' << 8) | 'I'), "load P001");
    snprintf(area, sizeof area, "P0000002%-24s", "NUT");
    rc = call(a, 1, "ISRT", area, 32, "PART     ");
    CHECK(rc == 0 || rc == (('I' << 8) | 'I'), "load P002");
    CHECK(oliviadb_sync(a) == 0, "sync");

    if (strcmp(phase, "hold") == 0) {
        CHECK(call(a, 1, "GU  ", area, 32, ONE_QB) == 0, "reserve P001");
        CHECK(call(a, 1, "GU  ", area, 32, TWO) == 0, "leave P001");
        printf("%s\n", fails ? "FAIL" : "held");
        fflush(stdout);
        sleep(60);
        return 1;
    }
    int remote = oliviadb_is_remote(s);
    oliviadb_program *b = oliviadb_schedule(s, "QPARTPSB", OLIVIADB_RUNTIME_ASCII_LE);
    CHECK(b != NULL, "schedule B");
    if (!b) return 1;
    if (strcmp(phase, "take") == 0) {
        /* In client mode the call is answered once the server has ended the holder. */
        CHECK(call(b, 1, "GHU ", area, 32, ONE) == 0, "P001 after its holder died");
    } else {
        CHECK(call(a, 1, "GU  ", area, 32, ONE_QB) == 0, "A reserves P001");
        CHECK(call(a, 1, "GU  ", area, 32, TWO) == 0, "A leaves P001");
        if (online) {
            if (!remote) CHECK(call(b, 1, "GU  ", area, 32, ONE) == WAITS, "B GU");
            CHECK(start_waiting(b, remote), "B GHU waits");
            CHECK(call(a, 0, "DEQ ", class_a, 1, NULL) == 0, "DEQ A");
            CHECK(waits(), "B GHU after DEQ of another class");
            CHECK(call(a, 0, "DEQ ", class_b, 1, NULL) == 0, "DEQ B");
            CHECK(granted() == 0, "B GHU after DEQ");
        } else {
            CHECK(call(b, 1, "GU  ", area, 32, ONE) == 0, "B GU");
            CHECK(call(b, 1, "GHU ", area, 32, ONE) == 0, "B GHU");
            CHECK(call(a, 0, "DEQ ", class_a, 1, NULL) == 0, "DEQ A");
            CHECK(call(a, 0, "DEQ ", class_b, 1, NULL) == 0, "DEQ B");
        }
        CHECK(oliviadb_sync(b) == 0, "B sync");
        CHECK(oliviadb_sync(a) == 0, "A sync");
        /* GN calls with Q: each one is a call of the program's, never run ahead of it. */
        CHECK(call(a, 1, "GU  ", area, 32, ONE_QA) == 0, "Q call 1");
        CHECK(call(a, 1, "GN  ", area, 32, "PART    *QA ") == 0, "Q call 2");
        rc = call(a, 1, "GU  ", area, 32, ONE_QA);
        if (online) {
            const char *abend = oliviadb_abend_code(a);
            CHECK(rc == ABENDED && abend && strcmp(abend, "U0779") == 0, "MAXQ=2: the third call ends U0779");
            CHECK(call(b, 1, "GHU ", area, 32, ONE) == 0, "B after A's abend");
            oliviadb_abort(a);
            a = NULL;
        } else {
            CHECK(rc == 0, "batch: MAXQ is not looked at");
        }
    }
    CHECK(oliviadb_terminate(b) == 0, "terminate B");
    if (a) CHECK(oliviadb_terminate(a) == 0, "terminate A");
    oliviadb_close(s);
    printf("%s\n", fails ? "FAIL" : "ok");
    return fails != 0;
}
