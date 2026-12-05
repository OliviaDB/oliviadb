/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* A single-PCB call driver in C: reads a call
 * script (C function, S SSA, D I/O area, X execute, * comment), calls CBLTDLI with
 * program storage in EBCDIC, prints what the driver prints. Bytes of the 13-byte key
 * feedback view past the PCB's KEYLEN are not PCB storage here and print as '?'.
 * usage: dlidrv <db dir> <library dir> <psb> <script> <keylen> */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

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

static void rtrim(char *s) {
    size_t n = strlen(s);
    while (n > 0 && s[n - 1] == ' ') s[--n] = 0;
}

int main(int argc, char **argv) {
    if (argc < 6) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    /* The reference runs' DBDs name the installation's randomizing modules, which this driver
     * does not have: OliviaDB's OLVHASH1 serves them, chosen explicitly (C ABI 15). */
    if (s) oliviadb_register_olvhash1(s, "*");
    if (!s || oliviadb_load_library(s, argv[2]) != 0) { fprintf(stderr, "%s\n", oliviadb_last_error()); return 1; }
    oliviadb_program *p = oliviadb_schedule(s, argv[3], OLIVIADB_RUNTIME_EBCDIC);
    if (!p) { fprintf(stderr, "%s\n", oliviadb_last_error()); return 1; }
    int keylen = atoi(argv[5]);
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    FILE *f = fopen(argv[4], "r");
    if (!f) return 1;
    char line[256];
    unsigned char func[4], ssa[3][70], io[200];
    int nssa = 0, calls = 0;
    e(func, "", 4);
    while (fgets(line, sizeof line, f)) {
        line[strcspn(line, "\r\n")] = 0;
        char card[81];
        memset(card, ' ', 80);
        card[80] = 0;
        memcpy(card, line, strlen(line) < 80 ? strlen(line) : 80);
        char text[71];
        memcpy(text, card + 2, 70);
        text[70] = 0;
        switch (card[0]) {
        case '*': {
            char c[73];
            memcpy(c, card, 72);
            c[72] = 0;
            rtrim(c);
            printf("%s\n", c);
            break;
        }
        case 'C':
            text[4] = 0;
            e(func, text, 4);
            nssa = 0;
            for (int i = 0; i < 3; i++) e(ssa[i], "", 70);
            e(io, "", 200);
            break;
        case 'S': {
            nssa++;
            int k = (nssa < 3 ? nssa : 3) - 1;
            e(ssa[k], text, 70);
            break;
        }
        case 'D':
            e(io, text, 200);
            break;
        case 'X': {
            calls++;
            int n = nssa < 3 ? nssa : 3;
            if (n == 0) CBLTDLI(func, pcb, io, NULL);
            else if (n == 1) CBLTDLI(func, pcb, io, ssa[0], NULL);
            else if (n == 2) CBLTDLI(func, pcb, io, ssa[0], ssa[1], NULL);
            else CBLTDLI(func, pcb, io, ssa[0], ssa[1], ssa[2], NULL);
            char fn[5], st[3], sg[9], lv[3], kf[14], ia[61], ib[61];
            a(fn, func, 4);
            a(st, pcb + 10, 2);
            a(sg, pcb + 20, 8);
            a(lv, pcb + 8, 2);
            int kl = (pcb[28] << 24) | (pcb[29] << 16) | (pcb[30] << 8) | pcb[31];
            int shown = keylen < 13 ? keylen : 13;
            a(kf, pcb + 36, shown);
            for (int i = shown; i < 13; i++) kf[i] = '?';
            kf[13] = 0;
            a(ia, io, 60);
            /* Built with explicit lengths: key feedback may hold X'00' bytes. */
            char out[200];
            size_t m = 0;
            m += (size_t)snprintf(out + m, sizeof out - m, "%s [%s] %s %02d %02d [", fn, st, sg, atoi(lv) % 100, kl % 100);
            memcpy(out + m, kf, 13);
            m += 13;
            m += (size_t)snprintf(out + m, sizeof out - m, "] [%s]", ia);
            while (m > 0 && out[m - 1] == ' ') m--;
            fwrite(out, 1, m, stdout);
            fputc('\n', stdout);
            int more = 0;
            for (int i = 60; i < 200; i++) if (io[i] != 0x40) more = 1;
            if (more) {
                a(ib, io + 60, 60);
                snprintf(out, sizeof out, "     +[%s]", ib);
                rtrim(out);
                printf("%s\n", out);
            }
            break;
        }
        }
    }
    fclose(f);
    if (oliviadb_terminate(p) != 0) { fprintf(stderr, "%s\n", oliviadb_last_error()); return 1; }
    printf("DLIDRV CALLS %04d\n", calls);
    oliviadb_close(s);
    return 0;
}
