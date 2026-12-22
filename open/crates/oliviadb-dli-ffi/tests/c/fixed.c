/* SPDX-License-Identifier: Apache-2.0 */
/* C ABI 13: the DL/I entry called the way a caller that does not use the variadic
 * convention calls it (a GnuCOBOL CALL): through a fixed-arity prototype of the exported
 * CBLTDLI symbol itself, with a parmcount, then with oliviadb_set_argc. A GU with six SSAs
 * passes ten arguments, so on Apple arm64 the last ones travel on the stack, past the eight
 * argument registers. The variadic form through the header's CBLTDLI (the twin
 * oliviadb_CBLTDLI_va on Apple arm64) must give the same. The library takes no argument slot
 * past the count it determines (see `gather` in src/lib.rs): a call that passes exactly its
 * arguments is all a fixed-arity caller provides. Prints "ok" and exits 0 when every check
 * holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <string.h>

/* The exported CBLTDLI symbol under a fixed-arity prototype. The header declares CBLTDLI
 * variadic where the conventions agree (and maps it to the twin on Apple arm64), so the
 * fixed-arity declaration takes another C name bound to the same symbol. */
#if defined(_MSC_VER)
/* MSVC has no asm labels: the fixed-arity prototype is a pointer to the exported symbol. The call
 * through it is the same fixed-arity call. */
typedef int (*fixed10)(void *, void *, void *, void *, void *, void *, void *, void *, void *, void *);
#define fixed_CBLTDLI ((fixed10)(void (*)(void))CBLTDLI)
#else
#if defined(__APPLE__)
#define SYMBOL(n) "_" n
#else
#define SYMBOL(n) n
#endif
int fixed_CBLTDLI(void *, void *, void *, void *, void *, void *, void *, void *, void *, void *)
    __asm__(SYMBOL("CBLTDLI"));
#endif
typedef int (*fixed5)(void *, void *, void *, void *, void *);

static const char *DBD =
    "         DBD   NAME=DEEPDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=L1,PARENT=0,BYTES=4\n         FIELD NAME=(K1,SEQ,U),BYTES=4,START=1\n"
    "         SEGM  NAME=L2,PARENT=L1,BYTES=4\n         FIELD NAME=(K2,SEQ,U),BYTES=4,START=1\n"
    "         SEGM  NAME=L3,PARENT=L2,BYTES=4\n         FIELD NAME=(K3,SEQ,U),BYTES=4,START=1\n"
    "         SEGM  NAME=L4,PARENT=L3,BYTES=4\n         FIELD NAME=(K4,SEQ,U),BYTES=4,START=1\n"
    "         SEGM  NAME=L5,PARENT=L4,BYTES=4\n         FIELD NAME=(K5,SEQ,U),BYTES=4,START=1\n"
    "         SEGM  NAME=L6,PARENT=L5,BYTES=8\n         FIELD NAME=(K6,SEQ,U),BYTES=4,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=DEEPDB,PROCOPT=A,KEYLEN=24\n"
    "         SENSEG NAME=L1,PARENT=0\n         SENSEG NAME=L2,PARENT=L1\n"
    "         SENSEG NAME=L3,PARENT=L2\n         SENSEG NAME=L4,PARENT=L3\n"
    "         SENSEG NAME=L5,PARENT=L4\n         SENSEG NAME=L6,PARENT=L5\n"
    "         PSBGEN LANG=COBOL,PSBNAME=DEEPPSB,CMPAT=YES\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s && oliviadb_define(s, DBD, strlen(DBD)) == 0 && oliviadb_define(s, PSB, strlen(PSB)) == 0, "define");
    oliviadb_program *p = oliviadb_schedule(s, "DEEPPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    char isrt[] = "ISRT", gu[] = "GU  ";
    /* Parmcounts: big-endian fullwords (the runtime above). */
    unsigned char four[4] = {0, 0, 0, 4}, nine[4] = {0, 0, 0, 9};
    char ssa[6][32], io[8];
    for (int l = 1; l <= 6; l++) snprintf(ssa[l - 1], sizeof ssa[0], "L%d      (K%d      = %04d)", l, l, l);
    char unq[6][10];
    for (int l = 1; l <= 6; l++) snprintf(unq[l - 1], sizeof unq[0], "L%d       ", l);
    /* The path, one level at a time: ISRT with the parent levels qualified. Fixed-arity
     * calls through a five-parameter prototype with a parmcount of four. */
    fixed5 call5 = (fixed5)fixed_CBLTDLI;
    for (int l = 1; l <= 6; l++) {
        memset(io, ' ', 8);
        char k[5];
        snprintf(k, sizeof k, "%04d", l);
        memcpy(io, k, 4);
        if (l == 1) {
            CHECK(call5(four, isrt, pcb, io, unq[0]) == 0, "ISRT L1 (parmcount, fixed)");
        } else {
            /* argument count: function, PCB, I/O area, l-1 qualified SSAs, the last unqualified */
            void *a[10] = {0};
            a[0] = isrt; a[1] = pcb; a[2] = io;
            for (int i = 0; i < l - 1; i++) a[3 + i] = ssa[i];
            a[3 + l - 1] = unq[l - 1];
            oliviadb_set_argc(3 + l);
            /* Exactly 3 + l arguments: a call through a prototype of that arity. */
            int rc;
            switch (l) {
            case 2: rc = ((int (*)(void *, void *, void *, void *, void *))fixed_CBLTDLI)(a[0], a[1], a[2], a[3], a[4]); break;
            case 3: rc = ((int (*)(void *, void *, void *, void *, void *, void *))fixed_CBLTDLI)(a[0], a[1], a[2], a[3], a[4], a[5]); break;
            case 4: rc = ((int (*)(void *, void *, void *, void *, void *, void *, void *))fixed_CBLTDLI)(a[0], a[1], a[2], a[3], a[4], a[5], a[6]); break;
            case 5: rc = ((int (*)(void *, void *, void *, void *, void *, void *, void *, void *))fixed_CBLTDLI)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]); break;
            default: rc = ((int (*)(void *, void *, void *, void *, void *, void *, void *, void *, void *))fixed_CBLTDLI)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8]); break;
            }
            CHECK(rc == 0, "ISRT (set_argc, fixed)");
        }
    }
    /* GU with six qualified SSAs and a parmcount of nine: ten arguments. */
    memset(io, 0, 8);
    CHECK(fixed_CBLTDLI(nine, gu, pcb, io, ssa[0], ssa[1], ssa[2], ssa[3], ssa[4], ssa[5]) == 0, "GU, ten arguments, fixed");
    CHECK(memcmp(io, "0006    ", 8) == 0, "GU's segment");
    CHECK(memcmp(pcb + 10, "  ", 2) == 0 && memcmp(pcb + 20, "L6      ", 8) == 0, "PCB status and segment name");
    /* The same through the header's variadic form. */
    memset(io, 0, 8);
    CHECK(oliviadb_CBLTDLI_va(nine, gu, pcb, io, ssa[0], ssa[1], ssa[2], ssa[3], ssa[4], ssa[5]) == 0, "GU, variadic twin");
    CHECK(memcmp(io, "0006    ", 8) == 0, "GU's segment, variadic twin");
    CHECK(oliviadb_terminate(p) == 0, "terminate");
    oliviadb_close(s);
    if (fails == 0) printf("ok\n");
    return fails == 0 ? 0 : 1;
}
