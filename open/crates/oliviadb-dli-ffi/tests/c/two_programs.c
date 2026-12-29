/* SPDX-License-Identifier: Apache-2.0 */
/* Several programs on one system handle in client mode (spec/dli-programs.md 2, "Programs and
 * connections"): a program whose call waits for a lock in the server holds up no other program's
 * calls, commit point, end or scheduling, nor oliviadb_close. Arguments: the store, then the
 * phase: "wait", "deadlock", "close", "many", "limit" (a server with 3 connections), "cut", "lost" or
 * "refuse" (the test cuts or mutes connections when the program prints "cut" and then writes
 * a line). Prints "ok" and exits 0 when every check holds. */
#include "oliviadb_dli.h"
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static const char *DBD =
    "         DBD   NAME=TPARTDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=PART,PARENT=0,BYTES=32\n"
    "         FIELD NAME=(PARTKEY,SEQ,U),BYTES=8,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=TPARTDB,PROCOPT=A,KEYLEN=8\n"
    "         SENSEG NAME=PART,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=TPARTPSB,CMPAT=YES\n         END\n";

#define ABENDED (-2)
#define LOST (-5)
#define ONE "PART    (PARTKEY  =P0000001)"
#define TWO "PART    (PARTKEY  =P0000002)"
#define MANY 40

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

/* One database call with the I/O area and one SSA. */
static int call(oliviadb_program *p, const char *func, char *area, const char *ssa) {
    char s[64];
    oliviadb_arg args[2] = {{area, 32}};
    strcpy(s, ssa);
    args[1].ptr = s;
    args[1].len = strlen(s);
    return oliviadb_call(p, 1, func, NULL, 0, args, 2);
}

/* A get-hold made on a thread of its own, since in client mode it is answered when granted. */
typedef struct { oliviadb_program *p; const char *ssa; int rc; volatile int done; pthread_t t; char area[64]; } waiter;

static void *run_wait(void *arg) {
    waiter *w = arg;
    w->rc = call(w->p, "GHU ", w->area, w->ssa);
    w->done = 1;
    return NULL;
}

/* Starts it; true when it is still waiting half a second later. */
static int start_waiting(waiter *w, oliviadb_program *p, const char *ssa) {
    w->p = p;
    w->ssa = ssa;
    w->done = 0;
    if (pthread_create(&w->t, NULL, run_wait, w) != 0) return 0;
    usleep(500000);
    return !w->done;
}

static int joined(waiter *w) {
    pthread_join(w->t, NULL);
    return w->rc;
}

/* Gets the root for update and replaces it: locked until the program's commit point. */
static int change(oliviadb_program *p, const char *ssa) {
    char area[64];
    int rc = call(p, "GHU ", area, ssa);
    if (rc != 0) return rc;
    area[8]++;
    return call(p, "REPL", area, "PART     ");
}

static oliviadb_program *schedule(oliviadb_system *s) {
    oliviadb_program *p = oliviadb_schedule(s, "TPARTPSB", OLIVIADB_RUNTIME_ASCII_LE);
    CHECK(p != NULL, "schedule");
    if (!p) exit(1);
    return p;
}

/* A commit point whose connection the test cuts, asked about by the thread that made it. */
typedef struct { oliviadb_program *p; int sync, outcome; pthread_t t; } committer;
static oliviadb_system *sys_of_threads;

static void *run_commit(void *arg) {
    committer *c = arg;
    c->sync = oliviadb_sync(c->p);
    usleep(300000); /* both are lost before either is asked about */
    c->outcome = oliviadb_outcome(sys_of_threads);
    return NULL;
}

static void *run_sync(void *arg) {
    committer *c = arg;
    c->sync = oliviadb_sync(c->p);
    return NULL;
}

/* A program of a thread of its own: scheduled, one call, ended. */
static void *run_short(void *arg) {
    oliviadb_system *s = arg;
    char area[64];
    oliviadb_program *p = oliviadb_schedule(s, "TPARTPSB", OLIVIADB_RUNTIME_ASCII_LE);
    if (!p) return "not scheduled";
    int rc = call(p, "GU  ", area, ONE);
    usleep(100000);
    if (oliviadb_terminate(p) != 0 || rc != 0) return "failed";
    return NULL;
}

static void *run_refused(void *arg) {
    static char why[512];
    oliviadb_program *p = oliviadb_schedule((oliviadb_system *)arg, "TPARTPSB", OLIVIADB_RUNTIME_ASCII_LE);
    if (p) { oliviadb_terminate(p); return NULL; }
    snprintf(why, sizeof why, "%s", oliviadb_last_error());
    return why;
}

/* More programs than the server takes connections (the test sets the limit to 3). */
static void limit(oliviadb_system *s, oliviadb_program *a) {
    char area[64];
    pthread_t t[8];
    for (int i = 0; i < 8; i++) pthread_create(&t[i], NULL, run_short, s);
    for (int i = 0; i < 8; i++) {
        void *failed = NULL;
        pthread_join(t[i], &failed);
        CHECK(failed == NULL, failed ? (char *)failed : "a thread's program");
    }
    /* One thread cannot wait for itself: its programs past the limit share a connection. */
    oliviadb_program *p[6];
    for (int i = 0; i < 6; i++) p[i] = schedule(s);
    for (int i = 0; i < 6; i++) CHECK(call(p[i], "GU  ", area, ONE) == 0, "a program past the limit");
    CHECK(call(a, "GU  ", area, ONE) == 0, "A still works");
    /* The connections are all taken: another thread's schedule waits, as long as it may. */
    pthread_t r;
    void *why = NULL;
    pthread_create(&r, NULL, run_refused, s);
    pthread_join(r, &why);
    CHECK(why && strstr(why, "schedule_timeout_ms"), "the wait ends at schedule_timeout_ms");
    for (int i = 0; i < 6; i++) CHECK(oliviadb_terminate(p[i]) == 0, "terminate");
    pthread_create(&r, NULL, run_refused, s);
    pthread_join(r, &why);
    CHECK(why == NULL, "a connection is free again");
    CHECK(oliviadb_terminate(a) == 0, "terminate A");
}

static void many(oliviadb_system *s) {
    static waiter w[MANY];
    oliviadb_program *holder = schedule(s);
    char area[64];
    CHECK(call(holder, "GHU ", area, ONE) == 0, "holder GHU");
    oliviadb_program *p[MANY];
    for (int i = 0; i < MANY; i++) p[i] = schedule(s);
    for (int i = 0; i < MANY; i++) {
        w[i].p = p[i];
        w[i].ssa = ONE;
        pthread_create(&w[i].t, NULL, run_wait, &w[i]);
    }
    usleep(500000);
    for (int i = 0; i < MANY; i++) CHECK(!w[i].done, "waits for the holder");
    CHECK(oliviadb_terminate(holder) == 0, "holder ends while forty wait");
    /* Each is granted in turn and ends, which grants the next one. */
    for (int left = MANY, ended[MANY] = {0}; left > 0; usleep(1000)) {
        for (int i = 0; i < MANY; i++) {
            if (ended[i] || !w[i].done) continue;
            CHECK(joined(&w[i]) == 0, "granted");
            CHECK(oliviadb_terminate(p[i]) == 0, "terminate");
            ended[i] = 1;
            left--;
        }
    }
    /* The handle goes on working, on connections already open. */
    for (int i = 0; i < 100; i++) {
        oliviadb_program *q = schedule(s);
        CHECK(call(q, "GHU ", area, ONE) == 0, "later program");
        CHECK(oliviadb_terminate(q) == 0, "later program ends");
    }
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    const char *phase = argv[2];
    alarm(60); /* a call that hangs ends the run */
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s != NULL, "open");
    if (!s) return 1;
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0, "define DBD");
    CHECK(oliviadb_define(s, PSB, strlen(PSB)) == 0, "define PSB");
    char area[64];
    oliviadb_program *a = schedule(s);
    snprintf(area, sizeof area, "P0000001%-24s", "BOLT");
    int rc = call(a, "ISRT", area, "PART     ");
    CHECK(rc == 0 || rc == (('I' << 8) | 'I'), "load P001");
    snprintf(area, sizeof area, "P0000002%-24s", "NUT");
    rc = call(a, "ISRT", area, "PART     ");
    CHECK(rc == 0 || rc == (('I' << 8) | 'I'), "load P002");
    CHECK(oliviadb_sync(a) == 0, "sync");
    static waiter w;

    if (strcmp(phase, "many") == 0) {
        CHECK(oliviadb_terminate(a) == 0, "terminate");
        many(s);
        oliviadb_close(s);
    } else if (strcmp(phase, "wait") == 0) {
        oliviadb_program *b = schedule(s);
        CHECK(call(a, "GHU ", area, ONE) == 0, "A holds P001");
        CHECK(start_waiting(&w, b, ONE), "B waits");
        area[8] = 'C'; /* a change: an empty unit of work records no commit point */
        CHECK(call(a, "REPL", area, "PART     ") == 0, "A replaces while B waits");
        CHECK(oliviadb_sync(a) == 0, "A's commit point while B waits");
        CHECK(joined(&w) == 0, "B after A's commit point");
        CHECK(oliviadb_outcome(s) == 1, "the commit point committed");
        CHECK(oliviadb_terminate(b) == 0, "terminate B");
        CHECK(oliviadb_terminate(a) == 0, "terminate A");
        oliviadb_close(s);
    } else if (strcmp(phase, "deadlock") == 0) {
        oliviadb_program *b = schedule(s);
        CHECK(change(a, ONE) == 0, "A changes P001");
        CHECK(change(b, TWO) == 0, "B changes P002");
        CHECK(start_waiting(&w, b, ONE), "B waits for P001");
        int rca = call(a, "GHU ", area, TWO);
        int rcb = joined(&w);
        CHECK((rca == ABENDED) + (rcb == ABENDED) == 1, "one victim");
        CHECK((rca == 0) + (rcb == 0) == 1, "the other goes on");
        const char *abend = oliviadb_abend_code(rca == ABENDED ? a : b);
        CHECK(abend && strcmp(abend, "U0777") == 0, "U0777");
        if (rca == ABENDED) { oliviadb_abort(a); CHECK(oliviadb_terminate(b) == 0, "B ends"); }
        else { oliviadb_abort(b); CHECK(oliviadb_terminate(a) == 0, "A ends"); }
        oliviadb_close(s);
    } else if (strcmp(phase, "close") == 0) {
        oliviadb_program *b = schedule(s);
        CHECK(call(a, "GHU ", area, ONE) == 0, "A holds P001");
        CHECK(start_waiting(&w, b, ONE), "B waits");
        oliviadb_program *c = schedule(s);
        CHECK(call(c, "GHU ", area, TWO) == 0, "C, scheduled while B waits, works");
        oliviadb_abort(c);
        oliviadb_close(s);
        CHECK(!w.done, "B still waits after the close");
        CHECK(oliviadb_terminate(a) == 0, "A ends after the close");
        CHECK(joined(&w) == 0, "B is granted");
        CHECK(oliviadb_terminate(b) == 0, "terminate B");
    } else if (strcmp(phase, "limit") == 0) {
        limit(s, a);
        oliviadb_close(s);
    } else if (strcmp(phase, "lost") == 0) {
        oliviadb_program *b = schedule(s);
        uint64_t ida = oliviadb_program_id(a), idb = oliviadb_program_id(b);
        CHECK(change(a, ONE) == 0, "A changes P001");
        CHECK(change(b, TWO) == 0, "B changes P002");
        /* The test now loses A's answer and B's request. */
        printf("cut\n");
        fflush(stdout);
        CHECK(getchar() != EOF, "the test's line");
        sys_of_threads = s;
        static committer ca, cb;
        ca.p = a;
        cb.p = b;
        pthread_create(&ca.t, NULL, run_commit, &ca);
        pthread_create(&cb.t, NULL, run_commit, &cb);
        usleep(500000);
        printf("cut\n");
        fflush(stdout);
        pthread_join(ca.t, NULL);
        pthread_join(cb.t, NULL);
        CHECK(ca.sync == LOST && cb.sync == LOST, "both commit points lost");
        CHECK(ca.outcome == 1, "A's thread is told of A's");
        CHECK(cb.outcome == 0, "B's thread is told of B's");
        oliviadb_abort(a);
        oliviadb_abort(b);
        CHECK(oliviadb_terminate(schedule(s)) == 0, "another program");
        CHECK(oliviadb_program_outcome(s, ida) == 1, "A's, by its program");
        CHECK(oliviadb_program_outcome(s, idb) == 0, "B's, by its program");
        CHECK(oliviadb_program_outcome(s, 999999) == -1, "no such program");
        oliviadb_close(s);
    } else if (strcmp(phase, "refuse") == 0) {
        /* Two lost answers and a thread with none of its own: it is not told either. */
        oliviadb_program *b = schedule(s);
        CHECK(change(a, ONE) == 0, "A changes P001");
        CHECK(change(b, TWO) == 0, "B changes P002");
        printf("cut\n");
        fflush(stdout);
        CHECK(getchar() != EOF, "the test's line");
        static committer ca, cb;
        sys_of_threads = s;
        ca.p = a;
        cb.p = b;
        pthread_create(&ca.t, NULL, run_sync, &ca);
        pthread_create(&cb.t, NULL, run_sync, &cb);
        usleep(500000);
        printf("cut\n");
        fflush(stdout);
        pthread_join(ca.t, NULL);
        pthread_join(cb.t, NULL);
        CHECK(ca.sync == LOST && cb.sync == LOST, "both commit points lost");
        CHECK(oliviadb_outcome(s) == -1 && strstr(oliviadb_last_error(), "oliviadb_program_outcome"), "refused");
        CHECK(oliviadb_program_outcome(s, oliviadb_program_id(b)) == 0, "B's");
        CHECK(oliviadb_outcome(s) == 1, "only A's is left in question");
        oliviadb_abort(a);
        oliviadb_abort(b);
        oliviadb_close(s);
    } else if (strcmp(phase, "cut") == 0) {
        oliviadb_program *b = schedule(s);
        CHECK(change(b, TWO) == 0, "B changes P002");
        CHECK(call(a, "GHU ", area, ONE) == 0, "A holds P001");
        CHECK(start_waiting(&w, b, ONE), "B waits");
        printf("cut\n");
        fflush(stdout);
        CHECK(getchar() != EOF, "the test's line");
        CHECK(joined(&w) == LOST, "B's connection ended");
        CHECK(call(a, "REPL", area, "PART     ") == 0, "A goes on");
        CHECK(oliviadb_sync(a) == 0, "A commits");
        oliviadb_abort(b);
        oliviadb_program *c = schedule(s);
        CHECK(call(c, "GHU ", area, TWO) == 0, "what B held is free");
        CHECK(oliviadb_terminate(c) == 0, "terminate C");
        CHECK(oliviadb_terminate(a) == 0, "terminate A");
        /* Every connection ends while the handle keeps them for later programs. */
        printf("cut\n");
        fflush(stdout);
        CHECK(getchar() != EOF, "the test's line");
        oliviadb_program *d = schedule(s);
        CHECK(call(d, "GHU ", area, TWO) == 0, "a program after its kept connection ended");
        CHECK(oliviadb_terminate(d) == 0, "terminate D");
        oliviadb_close(s);
    } else {
        return 2;
    }
    printf("%s\n", fails ? "FAIL" : "ok");
    return fails != 0;
}
