/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* ABI version 2: host-owned masks, oliviadb_call with lengths, mask lengths, randomizer with
 * context, module name, RMNAME parameters and failure, resolver, mapped stores, unload
 * and reload. ASCII runtime. Prints "ok" on success. usage: v2 <dir> */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

static const char *HDAM =
    "         DBD   NAME=HDB2,ACCESS=(HDAM,VSAM),RMNAME=(MYRAND,3,7,900)\n"
    "         SEGM  NAME=R,PARENT=0,BYTES=10\n"
    "         FIELD NAME=(K,SEQ,U),BYTES=4,START=1\n"
    "         SEGM  NAME=C,PARENT=R,BYTES=6\n"
    "         FIELD NAME=(CK,SEQ,U),BYTES=2,START=1\n";
static const char *PSB =
    "MAIN     PCB   TYPE=DB,DBDNAME=HDB2,PROCOPT=A,KEYLEN=6\n"
    "         SENSEG NAME=R,PARENT=0\n         SENSEG NAME=C,PARENT=R\n"
    "         PSBGEN LANG=COBOL,PSBNAME=V2PSB,CMPAT=YES\n";

struct ctx { int calls; char module[16]; uint32_t bytes; int fail_on_z; };

static int rand2(void *c, const char *module, const unsigned char *key, size_t len, const oliviadb_rmname *rm,
                 uint32_t *block, uint32_t *anchor) {
    struct ctx *x = c;
    x->calls++;
    strncpy(x->module, module, 15);
    x->bytes = rm->bytes;
    if (x->fail_on_z && len > 0 && key[0] == 'Z') return 8;
    *block = 1 + (key[len - 1] % rm->blocks);
    *anchor = 1 + (key[len - 1] % rm->anchors);
    return 0;
}

static int resolve(void *c, int kind, const char *name, const char **text, size_t *len) {
    int *n = c;
    (*n)++;
    if (kind == 0 && strcmp(name, "HDB2") == 0) { *text = HDAM; *len = strlen(HDAM); return 0; }
    if (kind == 1 && strcmp(name, "V2PSB") == 0) { *text = PSB; *len = strlen(PSB); return 0; }
    return 1;
}

static int st(int rc) { return rc; }

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    char p1[512], p2[512], unl[512];
    snprintf(p1, sizeof p1, "%s/sys", argv[1]);
    snprintf(p2, sizeof p2, "%s/hdb2-data", argv[1]);
    snprintf(unl, sizeof unl, "%s/hdb2.unl", argv[1]);
    CHECK(oliviadb_abi_version() >= 2, "abi version");
    oliviadb_system *s = oliviadb_open(p1, 1);
    CHECK(s != NULL, "open");
    int resolved = 0;
    CHECK(oliviadb_set_resolver(s, resolve, &resolved) == 0, "resolver");
    struct ctx cx = {0};
    CHECK(oliviadb_register_randomizer2(s, "*", rand2, &cx) == 0, "randomizer2");
    CHECK(oliviadb_map_database(s, "HDB2", p2) == 0, "map database");
    /* SETS and ROLS below need dynamic backout: a batch step with BKO=Y and its log on
     * disk (ABI version 7; oliviadb_schedule schedules as BKO=N, where they get AL). */
    oliviadb_program *p = oliviadb_schedule_batch(s, "V2PSB", OLIVIADB_RUNTIME_ASCII_BE, 1, 1);
    CHECK(p != NULL && resolved >= 2, "schedule through the resolver");
    CHECK(oliviadb_mask_len(p, 0) == 48 && oliviadb_mask_len(p, 1) == 42, "mask lengths");
    unsigned char mask[64];
    memset(mask, 0xEE, sizeof mask);
    CHECK(oliviadb_mask_init(p, 1, mask, 10) == -1, "short mask refused");
    CHECK(oliviadb_mask_init(p, 1, mask, sizeof mask) == 0 && memcmp(mask, "HDB2    ", 8) == 0, "mask init");
    char io[16];
    for (int k = 0; k < 5; k++) {
        char r[11];
        snprintf(r, sizeof r, "K00%dROOTV", k);
        memcpy(io, r, 10);
        oliviadb_arg a[2] = {{io, 10}, {"R        ", 9}};
        CHECK(oliviadb_call(p, 1, "ISRT", mask, sizeof mask, a, 2) == 0, "ISRT root on host mask");
        memcpy(io, "C1CHLD", 6);
        oliviadb_arg b[3] = {{io, 6}, {"R       (K       = XXXX)", 24}, {"C        ", 9}};
        char q[25];
        snprintf(q, sizeof q, "R       (K       = K00%d)", k);
        b[1].ptr = q;
        CHECK(oliviadb_call(p, 1, "ISRT", mask, sizeof mask, b, 3) == 0, "ISRT child with SSA lengths");
    }
    CHECK(cx.calls > 0 && strcmp(cx.module, "MYRAND") == 0 && cx.bytes == 900, "randomizer saw module and RMNAME");
    /* Randomizer failure: AO. */
    cx.fail_on_z = 1;
    memcpy(io, "ZZZZROOTV ", 10);
    oliviadb_arg z[2] = {{io, 10}, {"R        ", 9}};
    CHECK(st(oliviadb_call(p, 1, "ISRT", mask, sizeof mask, z, 2)) == (('A' << 8) | 'O'), "randomizer failure gives AO");
    CHECK(strstr(oliviadb_last_error(), "MYRAND") != NULL, "error names the module");
    cx.fail_on_z = 0;
    /* As BKO=N (oliviadb_schedule) SETS gets AL. */
    {
        oliviadb_program *q = oliviadb_schedule(s, "V2PSB", OLIVIADB_RUNTIME_ASCII_BE);
        unsigned char qmask[48], qa[8] = {0, 8, 0, 0, 'D', 'A', 'T', 'A'}, qt[4] = {'T', 'O', 'K', '0'};
        oliviadb_mask_init(q, 0, qmask, sizeof qmask);
        oliviadb_arg qs[2] = {{qa, 8}, {qt, 4}};
        CHECK(oliviadb_call(q, 0, "SETS", qmask, sizeof qmask, qs, 2) == ('A' << 8 | 'L'), "SETS as BKO=N gets AL");
        oliviadb_abort(q);
    }
    /* System service call with explicit lengths: SETS then ROLS. */
    unsigned char setsio[8] = {0, 8, 0, 0, 'D', 'A', 'T', 'A'};
    unsigned char iomask[48];
    oliviadb_mask_init(p, 0, iomask, sizeof iomask);
    oliviadb_arg sa[2] = {{setsio, 8}, {"TOK1", 4}};
    CHECK(oliviadb_call(p, 0, "SETS", iomask, sizeof iomask, sa, 2) == 0, "SETS");
    memcpy(io, "K009ROOTV ", 10);
    oliviadb_arg r9[2] = {{io, 10}, {"R        ", 9}};
    CHECK(oliviadb_call(p, 1, "ISRT", mask, sizeof mask, r9, 2) == 0, "ISRT after SETS");
    unsigned char back[8] = {0, 8, 0, 0, ' ', ' ', ' ', ' '};
    oliviadb_arg ra[2] = {{back, 8}, {"TOK1", 4}};
    CHECK(oliviadb_call(p, 0, "ROLS", iomask, sizeof iomask, ra, 2) == 0 && memcmp(back + 4, "DATA", 4) == 0, "ROLS restores");
    oliviadb_arg g9[2] = {{io, 10}, {"R       (K       = K009)", 24}};
    CHECK(oliviadb_call(p, 1, "GU  ", mask, sizeof mask, g9, 2) == (('G' << 8) | 'E'), "rolled back");
    /* Entry point on a registered host mask. */
    CHECK(oliviadb_register_mask(p, 1, mask, sizeof mask) == 0, "register mask");
    oliviadb_set_current(p);
    char q2[] = "R       (K       = K003)";
    CHECK(CBLTDLI("GU  ", mask, io, q2, NULL) == 0 && memcmp(io, "K003", 4) == 0, "CBLTDLI on host mask");
    CHECK(oliviadb_terminate(p) == 0, "terminate");
    /* Unload, reload into a fresh system, compare. */
    CHECK(oliviadb_export(s, "HDB2", unl) == 10, "export 10 segments");
    oliviadb_close(s);
    char p3[512], p4[512];
    snprintf(p3, sizeof p3, "%s/sys2", argv[1]);
    snprintf(p4, sizeof p4, "%s/hdb2-copy", argv[1]);
    oliviadb_system *s2 = oliviadb_open(p3, 1);
    oliviadb_set_resolver(s2, resolve, &resolved);
    oliviadb_register_randomizer2(s2, "MYRAND", rand2, &cx);
    oliviadb_map_database(s2, "HDB2", p4);
    CHECK(oliviadb_import(s2, "HDB2", unl, OLIVIADB_RUNTIME_ASCII_BE) == 10, "import 10 segments");
    oliviadb_program *p2p = oliviadb_schedule(s2, "V2PSB", OLIVIADB_RUNTIME_ASCII_BE);
    unsigned char m2[64];
    oliviadb_mask_init(p2p, 1, m2, sizeof m2);
    int n = 0;
    for (;;) {
        oliviadb_arg a[1] = {{io, sizeof io}};
        int rc = oliviadb_call(p2p, 1, "GN  ", m2, sizeof m2, a, 1);
        if (rc == (('G' << 8) | 'B')) break;
        CHECK(rc == 0 || rc == (('G' << 8) | 'A'), "GN after reload");
        n++;
        if (n > 20) break;
    }
    CHECK(n == 10, "reloaded segments");
    oliviadb_abort(p2p);
    /* Data sets: write two records, read them back. */
    CHECK(oliviadb_dataset_write(s2, "SEQ.IN", "AAAABBBB", 4, 2) == 0, "dataset write");
    char rb[8];
    CHECK(oliviadb_dataset_read(s2, "SEQ.IN", rb, sizeof rb, 4) == 2 && memcmp(rb, "AAAABBBB", 8) == 0, "dataset read");
    CHECK(oliviadb_set_dd(s2, "GIN", "SEQ.IN") == 0 && oliviadb_clear_dds(s2) == 0, "dd settings");
    /* Variable-length (RDW) records. */
    unsigned char v[] = {0, 7, 0, 0, 'a', 'b', 'c', 0, 5, 0, 0, 'Z'};
    CHECK(oliviadb_dataset_write_v(s2, "SEQ.V", v, sizeof v) == 0, "dataset write RDW");
    unsigned char vb[32];
    CHECK(oliviadb_dataset_read_v(s2, "SEQ.V", vb, sizeof vb) == 12 && memcmp(vb, v, 12) == 0, "dataset read RDW");
    CHECK(oliviadb_dataset_read_v(s2, "SEQ.V", vb, 8) == 12, "RDW read reports the size needed");
    unsigned char badv[] = {0, 2, 0, 0};
    CHECK(oliviadb_dataset_write_v(s2, "SEQ.V", badv, sizeof badv) == -1, "bad RDW refused");
    oliviadb_close(s2);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
