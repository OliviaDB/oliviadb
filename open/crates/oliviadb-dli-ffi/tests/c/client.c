/* SPDX-License-Identifier: Apache-2.0 */
/* C ABI 14, client mode (spec/dli-programs.md, section 2): a system bound to a DL/I server
 * with oliviadb_connect. The definitions are checked against the server's library; local
 * engine functions fail; calls run in the server; a connection that ends gives OLIVIADB_LOST
 * and oliviadb_outcome answers for the last commit point. The harness (c_abi_client.rs)
 * serves the store and stops the server when this program prints "STOP?" and reads a line.
 * argv: the server's address, the API key. Prints "ok" and exits 0 when every check holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *DBD =
    "         DBD   NAME=CLIDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=ROOT,PARENT=0,BYTES=12\n"
    "         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSB =
    "         PCB   TYPE=DB,DBDNAME=CLIDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=ROOT,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=CLIPSB,CMPAT=YES\n         END\n";
/* Two database PCBs on one database: the independent reads of ABI 19 (spec 3.8). */
static const char *PSB2 =
    "         PCB   TYPE=DB,DBDNAME=CLIDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=ROOT,PARENT=0\n"
    "         PCB   TYPE=DB,DBDNAME=CLIDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=ROOT,PARENT=0\n"
    "         PSBGEN LANG=COBOL,PSBNAME=CLIPSB2,CMPAT=YES\n         END\n";
/* The same DBD with another segment length: another source. */
static const char *OTHER =
    "         DBD   NAME=CLIDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=ROOT,PARENT=0,BYTES=16\n"
    "         FIELD NAME=(RK,SEQ,U),BYTES=4,START=1\n"
    "         DBDGEN\n         FINISH\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

static void wait_line(const char *what) {
    char line[64];
    printf("%s\n", what);
    fflush(stdout);
    if (!fgets(line, sizeof line, stdin)) exit(3);
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    char opts[256];
    snprintf(opts, sizeof opts, "{\"key\": \"%s\"}", argv[2]);
    CHECK(oliviadb_connect(argv[1], "{\"key\": \"wrong\"}") == NULL, "a refused credential fails the connect");
    CHECK(oliviadb_connect(argv[1], "{\"colour\": \"x\"}") == NULL, "an unknown option fails the connect");
    oliviadb_system *s = oliviadb_connect(argv[1], opts);
    CHECK(s != NULL && oliviadb_is_remote(s) == 1, "connect");
    if (!s) return 1;
    CHECK(oliviadb_abi_version() == 23, "ABI version 23");
    /* The definitions: the server's are accepted, another source of the same DBD is not. */
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0 && oliviadb_define(s, PSB, strlen(PSB)) == 0, "the server's definitions");
    CHECK(oliviadb_define(s, OTHER, strlen(OTHER)) == -1 && strstr(oliviadb_last_error(), "CLIDB") != NULL, "another source of CLIDB refused");
    /* Local engine functions fail in client mode. */
    CHECK(oliviadb_map_database(s, "CLIDB", "/tmp/x") == -1 && strstr(oliviadb_last_error(), "client mode") != NULL, "map_database refused");
    /* The data set calls say where the data sets are against a server. */
    CHECK(oliviadb_set_dd(s, "GIN", "X") == -1 && strstr(oliviadb_last_error(), "DL/I server's store") != NULL && strstr(oliviadb_last_error(), "GSAM") != NULL, "set_dd refused");
    CHECK(oliviadb_dataset_write(s, "X", "r", 1, 1) == -1 && strstr(oliviadb_last_error(), "DL/I server's store") != NULL && strstr(oliviadb_last_error(), "ISRT") != NULL, "dataset_write refused");

    oliviadb_program *p = oliviadb_schedule(s, "CLIPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL && oliviadb_pcb_count(p) == 2, "schedule");
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1), *iopcb = oliviadb_pcb_address(p, 0);
    char isrt[] = "ISRT", gu[] = "GU  ", chkp[] = "CHKP", root[] = "ROOT     ";
    char io[12];
    memcpy(io, "K001AAAAAAAA", 12);
    CHECK(CBLTDLI(isrt, pcb, io, root, NULL) == 0, "ISRT K001");
    /* A basic checkpoint: a commit point with the session's sequence number. */
    char id[14] = "CK000001     ";
    CHECK(CBLTDLI(chkp, iopcb, id, NULL) == 0, "CHKP");
    /* Group uncommitted inserts. The duplicate stops the group before K003. */
    char row2[] = "K002BBBBBBBB", duplicate[] = "K002CCCCCCCC", row3[] = "K003DDDDDDDD";
    oliviadb_arg args2[] = {{row2, 12}, {root, 9}};
    oliviadb_arg argsd[] = {{duplicate, 12}, {root, 9}};
    oliviadb_arg args3[] = {{row3, 12}, {root, 9}};
    unsigned char mask2[40], maskd[40];
    oliviadb_group_call batch[] = {
        {{'I','S','R','T'}, args2, 2, mask2, -99},
        {{'I','S','R','T'}, argsd, 2, maskd, -99},
        {{'I','S','R','T'}, args3, 2, NULL, -99}
    };
    CHECK(oliviadb_mask_len(p, 1) == sizeof mask2, "DB PCB mask length");
    CHECK(oliviadb_call_group(p, 1, pcb, sizeof mask2, batch, 3) == 2, "two insert results in one group");
    CHECK(batch[0].status == 0 && memcmp(mask2 + 10, "  ", 2) == 0, "first insert result");
    CHECK(batch[1].status == (('I' << 8) | 'I') && memcmp(maskd + 10, "II", 2) == 0, "duplicate result");
    CHECK(batch[2].status == -99, "no result for skipped insert");
    char q[] = "ROOT    (RK      = K001)";
    memset(io, 0, sizeof io);
    CHECK(CBLTDLI(gu, pcb, io, q, NULL) == 0 && memcmp(io, "K001AAAAAAAA", 12) == 0 && memcmp(pcb + 36, "K001", 4) == 0, "GU K001");

    /* The server goes away: the next call answers OLIVIADB_LOST; the checkpoint committed. */
    wait_line("STOP?");
    CHECK(CBLTDLI(gu, pcb, io, q, NULL) == OLIVIADB_LOST, "OLIVIADB_LOST");
    wait_line("STARTED?");
    CHECK(oliviadb_outcome(s) == 1, "the last commit point committed");
    oliviadb_abort(p);
    /* After the restart K001 is there and K002, never committed, is not. */
    p = oliviadb_schedule(s, "CLIPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule again");
    oliviadb_set_current(p);
    pcb = oliviadb_pcb_address(p, 1);
    CHECK(CBLTDLI(gu, pcb, io, q, NULL) == 0, "K001 committed");
    char q2[] = "ROOT    (RK      = K002)";
    CHECK(CBLTDLI(gu, pcb, io, q2, NULL) == (('G' << 8) | 'E'), "K002 backed out");
    /* ABI 18: an insert and its commit point in one request; a failing member commits nothing. */
    char row5[] = "K005EEEEEEEE", dup5[] = "K005FFFFFFFF";
    oliviadb_arg args5[] = {{row5, 12}, {root, 9}};
    oliviadb_arg argsd5[] = {{dup5, 12}, {root, 9}};
    unsigned char mask5[40];
    int committed = -1;
    oliviadb_group_call one[] = {{{'I','S','R','T'}, args5, 2, mask5, -99}};
    CHECK(oliviadb_call_group_sync(p, 1, pcb, sizeof mask5, one, 1, &committed) == 1 && committed == 1 && one[0].status == 0, "insert and commit point in one request");
    oliviadb_group_call two[] = {{{'I','S','R','T'}, argsd5, 2, mask5, -99}};
    CHECK(oliviadb_call_group_sync(p, 1, pcb, sizeof mask5, two, 1, &committed) == 1 && committed == 0 && two[0].status == (('I' << 8) | 'I'), "a duplicate commits nothing");
    char q5[] = "ROOT    (RK      = K005)";
    CHECK(CBLTDLI(gu, pcb, io, q5, NULL) == 0 && memcmp(io, "K005EEEEEEEE", 12) == 0, "K005 is there");
    CHECK(oliviadb_terminate(p) == 0, "terminate");

    /* ABI 19: GU through two PCBs in one request, then GN through both. The expected statuses and
     * data are the DL/I rules of GU and GN (IMS Application Programming API Reference): K001 and K005
     * are the committed roots, GN after the last root is GB, and a member's GB stops no other. */
    CHECK(oliviadb_define(s, PSB2, strlen(PSB2)) == 0, "define CLIPSB2");
    oliviadb_program *p2 = oliviadb_schedule(s, "CLIPSB2", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p2 != NULL, "schedule CLIPSB2");
    if (!p2) return 1;
    oliviadb_set_current(p2);
    char gn[] = "GN  ";
    unsigned char *pa = oliviadb_pcb_address(p2, 1), *pb = oliviadb_pcb_address(p2, 2);
    char ioa[12] = {0}, iob[12] = {0}, qa[] = "ROOT    (RK      = K001)", qb[] = "ROOT    (RK      = K005)";
    oliviadb_arg aa[] = {{ioa, 12}, {qa, 24}}, ab[] = {{iob, 12}, {qb, 24}};
    oliviadb_read_call rd[] = {
        {1, {'G','U',' ',' '}, pa, 40, aa, 2, -99},
        {2, {'G','U',' ',' '}, pb, 40, ab, 2, -99},
    };
    CHECK(oliviadb_call_reads(p2, rd, 2) == 2, "two GUs in one request");
    CHECK(rd[0].status == 0 && memcmp(ioa, "K001AAAAAAAA", 12) == 0 && memcmp(pa + 36, "K001", 4) == 0, "PCB 1 holds K001");
    CHECK(rd[1].status == 0 && memcmp(iob, "K005EEEEEEEE", 12) == 0 && memcmp(pb + 36, "K005", 4) == 0, "PCB 2 holds K005");
    /* Positions: GN through PCB 1 gives K005, through PCB 2 gives GB (K005 is the last root);
     * the GB of one does not stop the other, in either member order. */
    oliviadb_arg na[] = {{ioa, 12}}, nb[] = {{iob, 12}};
    oliviadb_read_call rd2[] = {
        {2, {'G','N',' ',' '}, pb, 40, nb, 1, -99},
        {1, {'G','N',' ',' '}, pa, 40, na, 1, -99},
    };
    CHECK(oliviadb_call_reads(p2, rd2, 2) == 2, "two GNs in one request");
    CHECK(rd2[0].status == (('G' << 8) | 'B') && memcmp(pb + 10, "GB", 2) == 0, "PCB 2: GB after the last root");
    CHECK(rd2[1].status == 0 && memcmp(ioa, "K005EEEEEEEE", 12) == 0, "PCB 1: GN gives K005");
    /* The ordinary call goes on from the position the request left. */
    oliviadb_set_current(p2);
    CHECK(CBLTDLI(gn, pa, ioa, NULL) == (('G' << 8) | 'B'), "PCB 1: the next GN is GB");
    /* Refused before anything runs: a PCB twice, a get hold, one member. */
    oliviadb_read_call same[] = {
        {1, {'G','U',' ',' '}, pa, 40, aa, 2, -99},
        {1, {'G','U',' ',' '}, pa, 40, aa, 2, -99},
    };
    CHECK(oliviadb_call_reads(p2, same, 2) < 0, "a PCB twice is refused");
    oliviadb_read_call hold[] = {
        {1, {'G','H','U',' '}, pa, 40, aa, 2, -99},
        {2, {'G','U',' ',' '}, pb, 40, ab, 2, -99},
    };
    CHECK(oliviadb_call_reads(p2, hold, 2) < 0, "a get hold is refused");
    CHECK(oliviadb_call_reads(p2, rd, 1) < 0, "one member is refused");
    CHECK(oliviadb_terminate(p2) == 0, "terminate CLIPSB2");

    /* A call that needs another program's lock waits in the server: it is never answered -3,
     * here it ends at the server's lock wait limit (abend U3310), and there is nothing for
     * oliviadb_waiting_for to say. */
    oliviadb_program *holder = oliviadb_schedule(s, "CLIPSB", OLIVIADB_RUNTIME_ASCII_BE);
    oliviadb_program *asker = oliviadb_schedule(s, "CLIPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(holder != NULL && asker != NULL, "schedule two programs");
    if (!holder || !asker) return 1;
    CHECK(oliviadb_program_id(holder) > 0 && oliviadb_program_id(holder) != oliviadb_program_id(asker), "program ids");
    char ghu[] = "GHU ", repl[] = "REPL";
    oliviadb_set_current(holder);
    CHECK(CBLTDLI(ghu, oliviadb_pcb_address(holder, 1), io, q, NULL) == 0, "the holder's GHU");
    CHECK(CBLTDLI(repl, oliviadb_pcb_address(holder, 1), io, NULL) == 0, "the holder's REPL");
    oliviadb_set_current(asker);
    CHECK(CBLTDLI(ghu, oliviadb_pcb_address(asker, 1), io, q, NULL) == -2, "waited in the server, not -3");
    CHECK(strcmp(oliviadb_abend_code(asker), "U3310") == 0, "the lock wait limit");
    uint64_t ids[2];
    CHECK(oliviadb_waiting_for(asker, ids, 2) == -1 && strstr(oliviadb_last_error(), "client mode") != NULL, "waiting_for in client mode");
    oliviadb_abort(asker);
    oliviadb_abort(holder);
    oliviadb_close(s);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
