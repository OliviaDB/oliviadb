/* SPDX-License-Identifier: Apache-2.0 */
/* IMS operational scenarios (OliviaDB/oliviadb#370) through the C ABI: the load with lookups,
 * the walk, and the delete of a key range with reads and inserts into the gap, at two sizes
 * eight times apart. Statuses are those of the IBM IMS Application Programming APIs manual
 * (GU, GN, ISRT, DLET: a deleted segment is not found, GE; GN ends with GB). Prints one line per
 * scenario and size, and "ok" when every check holds. The same scenarios run from the Python
 * and Java bindings. Argument 1: a new directory. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#if defined(_WIN32)
#include <windows.h>
#endif

static const char *DBD =
    "         DBD   NAME=PARTDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=PART,PARENT=0,BYTES=20\n"
    "         FIELD NAME=(PARTKEY,SEQ,U),BYTES=8,START=1,TYPE=C\n"
    "         SEGM  NAME=ITEM,PARENT=PART,BYTES=20\n"
    "         FIELD NAME=(IKEY,SEQ,U),BYTES=8,START=1,TYPE=C\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=PARTDB,PROCOPT=A,KEYLEN=16\n"
    "         SENSEG NAME=PART,PARENT=0\n         SENSEG NAME=ITEM,PARENT=PART\n"
    "         PSBGEN LANG=COBOL,PSBNAME=PARTPSB,CMPAT=YES\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)
#define GE (('G' << 8) | 'E')
#define GB (('G' << 8) | 'B')
#define GA (('G' << 8) | 'A')
#define GK (('G' << 8) | 'K')

static double now_ms(void) {
#if defined(_WIN32)
    /* MSVC has no clock_gettime: the monotonic clock of Windows. */
    LARGE_INTEGER count, freq;
    QueryPerformanceCounter(&count);
    QueryPerformanceFrequency(&freq);
    return count.QuadPart * 1000.0 / freq.QuadPart;
#else
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1000.0 + t.tv_nsec / 1e6;
#endif
}

static void ssa(char *out, int i) { snprintf(out, 40, "PART    (PARTKEY  =P%07d)", i); }

static int insert_root(void *pcb, int i, int items) {
    char io[64], q[40];
    char isrt[] = "ISRT", part[] = "PART     ", item[] = "ITEM     ";
    memset(io, ' ', sizeof io);
    snprintf(io, 9, "P%07d", i);
    io[8] = ' ';
    if (CBLTDLI(isrt, pcb, io, part, NULL) != 0) return 1;
    ssa(q, i);
    for (int k = 0; k < items; k++) {
        memset(io, ' ', sizeof io);
        snprintf(io, 9, "I%07d", k);
        io[8] = ' ';
        if (CBLTDLI(isrt, pcb, io, q, item, NULL) != 0) return 1;
    }
    return 0;
}

static int walk(void *pcb) {
    char gu[] = "GU  ", gn[] = "GN  ", io[64];
    int n = 0, rc;
    /* From the start: the first root, then every segment in hierarchic sequence. */
    if (CBLTDLI(gu, pcb, io, "PART     ", NULL) != 0) return -1;
    n = 1;
    while ((rc = CBLTDLI(gn, pcb, io, NULL)) != GB) {
        if (rc != 0 && rc != GA && rc != GK) return -1;
        n++;
    }
    return n;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 0);
    CHECK(s != NULL, "open");
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0, "define DBD");
    CHECK(oliviadb_define(s, PSB, strlen(PSB)) == 0, "define PSB");
    int sizes[2] = {200, 1600};
    for (int z = 0; z < 2; z++) {
        int n = sizes[z];
        /* A database per size: the second run starts from an empty one by deleting the first's roots. */
        oliviadb_program *p = oliviadb_schedule(s, "PARTPSB", OLIVIADB_RUNTIME_ASCII_BE);
        CHECK(p != NULL, "schedule");
        oliviadb_set_current(p);
        unsigned char *pcb = oliviadb_pcb_address(p, 1);
        char gu[] = "GU  ", ghu[] = "GHU ", dlet[] = "DLET", io[64], q[40];
        double t = now_ms();
        int bad = 0;
        for (int i = 0; i < n; i++) {
            bad |= insert_root(pcb, i, 2);
            if (i > 0) {
                ssa(q, i - 1);
                bad |= CBLTDLI(gu, pcb, io, q, NULL) != 0;
            }
            ssa(q, i);
            bad |= CBLTDLI(gu, pcb, io, q, NULL) != 0;
        }
        CHECK(!bad, "load with lookups");
        printf("scenario %-22s size %5d  time %8.1f ms\n", "load with lookups", n, now_ms() - t);
        t = now_ms();
        CHECK(walk(pcb) == 3 * n, "walk counts every segment");
        printf("scenario %-22s size %5d  time %8.1f ms\n", "walk", n, now_ms() - t);
        t = now_ms();
        int lo = n / 4, hi = n / 2;
        for (int i = lo; i < hi; i++) {
            ssa(q, i);
            CHECK(CBLTDLI(ghu, pcb, io, q, NULL) == 0, "GHU of a root to delete");
            CHECK(CBLTDLI(dlet, pcb, io, NULL) == 0, "DLET");
        }
        ssa(q, lo);
        CHECK(CBLTDLI(gu, pcb, io, q, NULL) == GE, "GU of a deleted root: GE");
        ssa(q, hi);
        CHECK(CBLTDLI(gu, pcb, io, q, NULL) == 0, "GU of the root after the range");
        CHECK(insert_root(pcb, lo, 2) == 0, "insert into the gap");
        ssa(q, lo);
        CHECK(CBLTDLI(gu, pcb, io, q, NULL) == 0, "GU of the root inserted into the gap");
        CHECK(walk(pcb) == 3 * (n - (hi - lo) + 1), "walk after the range delete");
        printf("scenario %-22s size %5d  time %8.1f ms\n", "delete range, gap", n, now_ms() - t);
        /* Empty the database for the next size. */
        while (CBLTDLI(gu, pcb, io, "PART     ", NULL) == 0) {
            CHECK(CBLTDLI(ghu, pcb, io, "PART     ", NULL) == 0 && CBLTDLI(dlet, pcb, io, NULL) == 0, "empty");
        }
        CHECK(oliviadb_terminate(p) == 0, "terminate");
    }
    oliviadb_close(s);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
