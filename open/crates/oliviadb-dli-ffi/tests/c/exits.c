/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* ABI version 11: an index maintenance exit routine (XDFLD EXTRTN=) from C. Return code 0
 * keeps an index entry, 4 suppresses it (Exit Routines, SC19-4217-02, "Secondary Index
 * Database Maintenance exit routine"); a PCB whose processing sequence is the index sees
 * only the entries kept. A database whose routine is not registered is not opened.
 * ASCII runtime. Prints "ok" on success. usage: exits <dir> */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

static const char *DBD =
    "         DBD   NAME=PDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=PART,PARENT=0,BYTES=20\n"
    "         FIELD NAME=(PNO,SEQ,U),BYTES=4,START=1\n"
    "         FIELD NAME=COLOR,BYTES=6,START=5\n"
    "         LCHILD NAME=(XSEG,PXDB),PTR=INDX\n"
    "         XDFLD NAME=XC,SRCH=COLOR,SUBSEQ=PNO,EXTRTN=CEXIT\n";
static const char *IDX =
    "         DBD   NAME=PXDB,ACCESS=(INDEX,VSAM)\n"
    "         SEGM  NAME=XSEG,PARENT=0,BYTES=10\n"
    "         FIELD NAME=(XK,SEQ,U),BYTES=10,START=1\n"
    "         LCHILD NAME=(PART,PDB),INDEX=XC\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=PDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=PART,PARENT=0\n"
    "         PCB   TYPE=DB,DBDNAME=PDB,PROCOPT=G,KEYLEN=10,PROCSEQ=PXDB\n"
    "         SENSEG NAME=PART,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=XPSB,CMPAT=YES\n";

struct seen { int calls; char exit[16], segment[16], xdfld[16]; size_t entry_len, source_len; };

static int no_grey(void *ctx, const char *exit, const char *segment, const char *xdfld, const unsigned char *entry,
                   size_t entry_len, const unsigned char *source, size_t source_len) {
    struct seen *s = ctx;
    s->calls++;
    strncpy(s->exit, exit, 15);
    strncpy(s->segment, segment, 15);
    strncpy(s->xdfld, xdfld, 15);
    s->entry_len = entry_len;
    s->source_len = source_len;
    (void)source;
    return memcmp(entry, "GREY", 4) == 0 ? 4 : 0;
}

static oliviadb_system *open_sys(const char *dir) {
    oliviadb_system *s = oliviadb_open(dir, 1);
    CHECK(s != NULL, "open");
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0 && oliviadb_define(s, IDX, strlen(IDX)) == 0 &&
              oliviadb_define(s, PSB, strlen(PSB)) == 0,
          "define");
    return s;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    char d1[512], d2[512];
    snprintf(d1, sizeof d1, "%s/a", argv[1]);
    snprintf(d2, sizeof d2, "%s/b", argv[1]);
    CHECK(oliviadb_abi_version() >= 11, "abi version");
    oliviadb_system *s = open_sys(d1);
    struct seen seen = {0};
    CHECK(oliviadb_register_index_exit(s, "CEXIT", no_grey, &seen) == 0, "register");
    oliviadb_program *p = oliviadb_schedule(s, "XPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    unsigned char m1[64], m2[64];
    oliviadb_mask_init(p, 1, m1, sizeof m1);
    oliviadb_mask_init(p, 2, m2, sizeof m2);
    const char *parts[] = {"P001RED  .........", "P002GREY .........", "P003BLUE ........."};
    char io[20];
    for (int k = 0; k < 3; k++) {
        memset(io, ' ', 20);
        memcpy(io, parts[k], strlen(parts[k]));
        oliviadb_arg a[2] = {{io, 20}, {"PART     ", 9}};
        CHECK(oliviadb_call(p, 1, "ISRT", m1, sizeof m1, a, 2) == 0, "ISRT");
    }
    CHECK(seen.calls == 3 && strcmp(seen.exit, "CEXIT") == 0 && strcmp(seen.segment, "PART") == 0 &&
              strcmp(seen.xdfld, "XC") == 0 && seen.entry_len == 10 && seen.source_len == 20,
          "the routine saw its name, the segment, the XDFLD, the entry and the source");
    const char *want[] = {"P003BLUE", "P001RED "};
    for (int k = 0; k < 3; k++) {
        oliviadb_arg g[2] = {{io, 20}, {"PART     ", 9}};
        int st = oliviadb_call(p, 2, k == 0 ? "GU  " : "GN  ", m2, sizeof m2, g, 2);
        if (k < 2) CHECK(st == 0 && memcmp(io, want[k], 8) == 0, "index order without the suppressed part");
        else CHECK(st == (('G' << 8) | 'B'), "end of the index");
    }
    oliviadb_terminate(p);
    oliviadb_close(s);
    /* Without the routine the database is not opened. */
    oliviadb_system *t = open_sys(d2);
    oliviadb_program *q = oliviadb_schedule(t, "XPSB", OLIVIADB_RUNTIME_ASCII_BE);
    if (q) {
        oliviadb_mask_init(q, 1, m1, sizeof m1);
        memcpy(io, "P009RED ", 8);
        oliviadb_arg a[2] = {{io, 20}, {"PART     ", 9}};
        CHECK(oliviadb_call(q, 1, "ISRT", m1, sizeof m1, a, 2) != 0, "ISRT refused");
        oliviadb_abort(q);
    }
    CHECK(strstr(oliviadb_last_error(), "CEXIT") != NULL, "the error names the routine");
    oliviadb_close(t);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
