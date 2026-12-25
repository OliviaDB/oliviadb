/* SPDX-License-Identifier: Apache-2.0 */
/* ABI version 10: a program's calls through the DL/I server's local call path. The server
 * runs with EBCDIC program storage; this program keeps its own masks. Statuses: II for a
 * duplicate root, GE for a key that is not there (Application Programming, "DL/I status
 * codes"). Prints "ok" on success. usage: local <socket> <mode 0|1> */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)
#define STATUS(a, b) (((a) << 8) | (b))

static void e(char *dst, const char *src, size_t n) {
    memset(dst, ' ', n);
    memcpy(dst, src, strlen(src) < n ? strlen(src) : n);
    oliviadb_to_ebcdic((unsigned char *)dst, n);
}

static int call(oliviadb_local *c, const char *func, void *mask, size_t ml, char *io, size_t iol, const char *ssa) {
    char f[4], s[64];
    e(f, func, 4);
    oliviadb_arg a[2] = {{io, iol}, {s, 0}};
    int n = 1;
    if (ssa) {
        e(s, ssa, strlen(ssa));
        a[1].len = strlen(ssa);
        n = 2;
    }
    return oliviadb_local_call(c, 1, f, mask, ml, a, n);
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    CHECK(oliviadb_abi_version() >= 10, "abi version");
    oliviadb_local *c = oliviadb_local_connect(argv[1], atoi(argv[2]));
    CHECK(c != NULL, "connect");
    if (!c) return 1;
    CHECK(oliviadb_local_schedule(c, "SRVPSB") == 2, "schedule: the I/O PCB and one DB PCB");
    size_t ml = oliviadb_local_mask_len(c, 1);
    CHECK(ml == 36 + 8, "mask length 36 + KEYLEN");
    unsigned char *mask = malloc(ml);
    CHECK(oliviadb_local_mask_init(c, 1, mask, ml) == 0, "mask init");
    char io[20], want[20], name[8];
    e(name, "SRVDB", 8);
    CHECK(memcmp(mask, name, 8) == 0, "mask starts with the DBD name");
    e(io, "C1", 6); memset(io + 6, 0x4B, 14);
    CHECK(call(c, "ISRT", mask, ml, io, 20, "ROOT     ") == 0, "ISRT C1");
    e(io, "C2", 6); memset(io + 6, 0x4B, 14);
    memcpy(want, io, 20);
    CHECK(call(c, "ISRT", mask, ml, io, 20, "ROOT     ") == 0, "ISRT C2");
    e(io, "C1", 6);
    CHECK(call(c, "ISRT", mask, ml, io, 20, "ROOT     ") == STATUS('I', 'I'), "duplicate ISRT gets II");
    /* An ISRT and a CHKP only read their I/O area ("ISRT call", "CHKP (basic) call", i/o area: an
     * input parameter): it may be a constant in read-only storage, as a COBOL literal is. */
    char *ro = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    CHECK(ro != MAP_FAILED, "mmap");
    e(ro, "C3", 6); memset(ro + 6, 0x4B, 14); e(ro + 20, "LIT00001", 8);
    CHECK(mprotect(ro, 4096, PROT_READ) == 0, "mprotect");
    CHECK(call(c, "ISRT", mask, ml, ro, 20, "ROOT     ") == 0, "ISRT C3 from a constant");
    char chkp[4];
    e(chkp, "CHKP", 4);
    size_t il = oliviadb_local_mask_len(c, 0);
    unsigned char *iomask = malloc(il);
    CHECK(oliviadb_local_mask_init(c, 0, iomask, il) == 0, "I/O PCB mask init");
    oliviadb_arg id = {ro + 20, 8};
    CHECK(oliviadb_local_call(c, 0, chkp, iomask, il, &id, 1) == 0, "CHKP with a constant ID");
    memset(io, 0, 20);
    CHECK(call(c, "GU", mask, ml, io, 20, "ROOT    (RK      = C2    )") == 0, "GU C2");
    CHECK(memcmp(io, want, 20) == 0, "GU returns the root");
    char lvl[2], key[6];
    e(lvl, "01", 2); e(key, "C2", 6);
    CHECK(memcmp(mask + 8, lvl, 2) == 0 && memcmp(mask + 36, key, 6) == 0, "mask: level 01, key feedback C2");
    CHECK(call(c, "GU", mask, ml, io, 20, "ROOT    (RK      = NOSUCH)") == STATUS('G', 'E'), "GU of a missing key gets GE");
    CHECK(oliviadb_local_call(c, 9, "GU  ", mask, ml, NULL, 0) == -1, "bad PCB index");
    CHECK(oliviadb_local_sync(c) == 0, "sync");
    CHECK(oliviadb_local_term(c) == 0, "term");
    oliviadb_local_close(c);
    free(mask);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
