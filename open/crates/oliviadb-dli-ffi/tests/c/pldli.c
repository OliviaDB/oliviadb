/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* The call sequences of two PL/I programs, made through PLITDLI
 * (parmcount, function, address of the PCB pointer, I/O area, SSAs) with program storage
 * in EBCDIC, printing what the programs print (PUT EDIT with A, A(10) and F(2) formats;
 * the first line carries the page-eject control character).
 * usage: pldli <db dir> <library dir> <1|2> */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static oliviadb_program *P;
static void *DBPCB;
static unsigned char IO[40];
static int first = 1;

static void e(unsigned char *d, const char *s, size_t n) {
    memset(d, ' ', n);
    size_t l = strlen(s);
    memcpy(d, s, l < n ? l : n);
    oliviadb_to_ebcdic(d, n);
}

static void a(char *out, const unsigned char *b, size_t n) {
    memcpy(out, b, n);
    oliviadb_from_ebcdic((unsigned char *)out, n);
    out[n] = 0;
}

static void put(const char *line) {
    printf("%c%s\n", first ? '1' : ' ', line);
    first = 0;
}

static int32_t fw(const unsigned char *b) { return (b[0] << 24) | (b[1] << 16) | (b[2] << 8) | b[3]; }

static unsigned char *C(const char *s, size_t n) {
    unsigned char *d = malloc(n);
    e(d, s, n);
    return d;
}

static void call(int n, const char *func, unsigned char *io, unsigned char *s1, unsigned char *s2) {
    unsigned char cnt[4] = {0, 0, 0, (unsigned char)n};
    unsigned char *f = C(func, 4);
    void *pp = DBPCB;
    if (n == 3) PLITDLI(cnt, f, &pp, io);
    else if (n == 4) PLITDLI(cnt, f, &pp, io, s1);
    else PLITDLI(cnt, f, &pp, io, s1, s2);
    free(f);
}

/* PLDLI1's SHOW: WHAT A(10), ST, LV, SG, KL F(2), KF (KEYLEN bytes), IO (20 bytes). */
static void show1(const char *what) {
    unsigned char *m = DBPCB;
    char st[3], lv[3], sg[9], kf[64], io[21], line[200];
    a(st, m + 10, 2);
    a(lv, m + 8, 2);
    a(sg, m + 20, 8);
    int kl = fw(m + 28);
    a(kf, m + 36, kl > 0 ? kl : 0);
    a(io, IO, 20);
    snprintf(line, sizeof line, "%-10.10s ST=%s LV=%s SG=%s KL=%2d KF=%s IO=%s", what, st, lv, sg, kl, kf, io);
    size_t n = strlen(line);
    while (n && line[n - 1] == ' ') line[--n] = 0;
    put(line);
}

/* PLDLI2's SHOW: WHAT A(10), ST, SG, KF, IO (16 bytes). */
static void show2(const char *what, const unsigned char *iov) {
    unsigned char *m = DBPCB;
    char st[3], sg[9], kf[64], io[17], line[200];
    a(st, m + 10, 2);
    a(sg, m + 20, 8);
    int kl = fw(m + 28);
    a(kf, m + 36, kl > 0 ? kl : 0);
    a(io, iov, 16);
    snprintf(line, sizeof line, "%-10.10s ST=%s SG=%s KF=%s IO=%s", what, st, sg, kf, io);
    size_t n = strlen(line);
    while (n && line[n - 1] == ' ') line[--n] = 0;
    put(line);
}

int main(int argc, char **argv) {
    if (argc < 4) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    /* The reference runs' DBDs name the installation's randomizing modules, which this driver
     * does not have: OliviaDB's OLVHASH1 serves them, chosen explicitly (C ABI 15). */
    if (s) oliviadb_register_olvhash1(s, "*");
    if (!s || oliviadb_load_library(s, argv[2]) != 0) { fprintf(stderr, "%s\n", oliviadb_last_error()); return 1; }
    P = oliviadb_schedule(s, "ORAPSBPI", OLIVIADB_RUNTIME_EBCDIC);
    if (!P) { fprintf(stderr, "%s\n", oliviadb_last_error()); return 1; }
    oliviadb_set_current(P);
    DBPCB = oliviadb_pcb_address(P, 1);
    if (argv[3][0] == '1') {
        unsigned char *m = DBPCB;
        char dbd[9], po[5], line[100];
        a(dbd, m, 8);
        a(po, m + 12, 4);
        snprintf(line, sizeof line, "PCB %s %s %3d", dbd, po, fw(m + 32));
        put(line);
        e(IO, "", 40);
        call(4, "GU", IO, C("ROOT     ", 9), NULL);
        show1("GU ROOT");
        int n = 0;
        while (memcmp((unsigned char *)DBPCB + 10, C("GB", 2), 2) != 0 && n < 40) {
            n++;
            e(IO, "", 40);
            call(3, "GN", IO, NULL, NULL);
            show1("GN");
        }
        char l[64];
        snprintf(l, sizeof l, "%-23s%10d", "CALLS", n);
        put(l);
        call(4, "GU", IO, C("ROOT    (RKEY     =R00002)", 26), NULL);
        show1("GU R2");
        for (int i = 0; i < 3; i++) {
            call(4, "GNP", IO, C("CHC      ", 9), NULL);
            show1("GNP CHC");
        }
        call(4, "GU", IO, C("ROOT    (RKEY     =R00004)", 26), NULL);
        show1("GU R4");
        call(4, "GU", IO, C("ROOT    (RKEY    >=R00003)", 26), NULL);
        show1("GU GE R3");
    } else {
        unsigned char seg[16];
        e(IO, "", 40);
        e(seg, "C9FROM PLI", 16);
        unsigned char *r3 = C("ROOT    (RKEY     =R00003)", 26);
        call(5, "ISRT", seg, r3, C("CHC      ", 9));
        show2("ISRT C9", IO);
        call(5, "ISRT", seg, r3, C("CHC      ", 9));
        show2("ISRT AGAIN", IO);
        unsigned char *c9 = C("CHC     (CKEY     =C9)", 22), *c1 = C("CHC     (CKEY     =C1)", 22);
        call(5, "GHU", IO, r3, c9);
        show2("GHU C9", IO);
        unsigned char rep[8];
        e(rep, "REPLACED", 8);
        memcpy(IO + 2, rep, 8);
        call(3, "REPL", IO, NULL, NULL);
        show2("REPL", IO);
        e(IO, "", 40);
        call(5, "GU", IO, r3, c9);
        show2("GU C9", IO);
        call(5, "GHU", IO, r3, c1);
        show2("GHU C1", IO);
        call(3, "DLET", IO, NULL, NULL);
        show2("DLET C1", IO);
        call(5, "GU", IO, r3, c1);
        show2("GU C1", IO);
        call(3, "REPL", IO, NULL, NULL);
        show2("REPL NO GH", IO);
    }
    if (oliviadb_terminate(P) != 0) { fprintf(stderr, "%s\n", oliviadb_last_error()); return 1; }
    oliviadb_close(s);
    return 0;
}
