/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* Exercises the C ABI: load through CBLTDLI with a NULL-terminated argument list,
 * retrieval with a parmcount, with oliviadb_set_argc, through PLITDLI and AIBTDLI. Data in
 * ASCII, big-endian binary. Prints "ok" and exits 0 when every check holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *DBD =
    "         DBD   NAME=BANKDB,ACCESS=(HIDAM,VSAM)\n"
    "         SEGM  NAME=CUST,PARENT=0,BYTES=20\n"
    "         FIELD NAME=(CUSTNO,SEQ,U),BYTES=6,START=1,TYPE=C\n"
    "         FIELD NAME=CNAME,BYTES=10,START=7,TYPE=C\n"
    "         SEGM  NAME=ACCT,PARENT=CUST,BYTES=12\n"
    "         FIELD NAME=(ACCTNO,SEQ,U),BYTES=4,START=1,TYPE=C\n"
    "         FIELD NAME=BAL,BYTES=4,START=5,TYPE=P\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSBL =
    "         PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=L,KEYLEN=10\n"
    "         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=ACCT,PARENT=CUST\n"
    "         PSBGEN LANG=COBOL,PSBNAME=LOADPSB,CMPAT=YES\n         END\n";
static const char *PSBA =
    "DBPCB    PCB   TYPE=DB,DBDNAME=BANKDB,PROCOPT=A,KEYLEN=10\n"
    "         SENSEG NAME=CUST,PARENT=0\n         SENSEG NAME=ACCT,PARENT=CUST\n"
    "         PSBGEN LANG=COBOL,PSBNAME=READPSB,CMPAT=YES\n         END\n";

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

static int status(const unsigned char *pcb) { return (pcb[10] << 8) | pcb[11]; }

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    oliviadb_system *s = oliviadb_open(argv[1], 1);
    CHECK(s != NULL, "open");
    CHECK(oliviadb_define(s, DBD, strlen(DBD)) == 0, "define DBD");
    CHECK(oliviadb_define(s, PSBL, strlen(PSBL)) == 0, "define load PSB");
    CHECK(oliviadb_define(s, PSBA, strlen(PSBA)) == 0, "define PSB");

    oliviadb_program *p = oliviadb_schedule(s, "LOADPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL && oliviadb_pcb_count(p) == 2, "schedule load");
    oliviadb_set_current(p);
    unsigned char *pcb = oliviadb_pcb_address(p, 1);
    CHECK(memcmp(pcb, "BANKDB  ", 8) == 0, "PCB DBD name at program start");
    char isrt[] = "ISRT", cust[] = "CUST     ", acct[] = "ACCT     ";
    char io[64];
    const char *custs[] = {"C00001ALPHA     XXXX", "C00002BRAVO     XXXX", "C00003CHARLIE   XXXX"};
    for (int i = 0; i < 3; i++) {
        memcpy(io, custs[i], 20);
        int rc = CBLTDLI(isrt, pcb, io, cust, NULL);
        CHECK(rc == 0, "load customer");
        for (int a = 0; a < 2; a++) {
            unsigned char seg[12] = {'A', '0', '0', (unsigned char)('1' + a), 0x00, 0x01, 0x23, 0x4C, ' ', ' ', ' ', ' '};
            memcpy(io, seg, 12);
            CHECK(CBLTDLI(isrt, pcb, io, acct, NULL) == 0, "load account");
        }
    }
    /* Out of sequence in load mode. */
    memcpy(io, custs[1], 20);
    CHECK(CBLTDLI(isrt, pcb, io, cust, NULL) == (('L' << 8) | 'C'), "LC for out-of-sequence root");
    CHECK(oliviadb_terminate(p) == 0, "terminate load");

    p = oliviadb_schedule(s, "READPSB", OLIVIADB_RUNTIME_ASCII_BE);
    CHECK(p != NULL, "schedule");
    oliviadb_set_current(p);
    pcb = oliviadb_pcb_address(p, 1);
    char gu[] = "GU  ", gn[] = "GN  ", gnp[] = "GNP ";
    char q[] = "CUST    (CUSTNO  = C00002)";
    /* parmcount form: 4 arguments follow. */
    int32_t four = 4;
    unsigned char four_be[4] = {0, 0, 0, 4};
    (void)four;
    memset(io, ' ', sizeof io);
    CHECK(CBLTDLI(four_be, gu, pcb, io, q) == 0, "GU with parmcount");
    CHECK(memcmp(io, "C00002BRAVO", 11) == 0, "GU data");
    CHECK(memcmp(pcb + 36, "C00002", 6) == 0, "key feedback");
    CHECK(memcmp(pcb + 8, "01", 2) == 0 && memcmp(pcb + 20, "CUST    ", 8) == 0, "level and segment name");
    /* oliviadb_set_argc form. */
    oliviadb_set_argc(3);
    CHECK(CBLTDLI(gnp, pcb, io) == 0, "GNP with set_argc");
    CHECK(memcmp(io, "A001", 4) == 0 && memcmp(pcb + 36, "C00002A001", 10) == 0, "GNP data and key feedback");
    CHECK(pcb[31] == 10, "key feedback length (big-endian fullword)");
    /* A packed field is compared byte by byte, as every field (System Utilities,
       SC19-3662-04, "FIELD statement", TYPE=): +1234 with sign F does not equal the stored
       +1234 with sign C; with sign C it does. */
    char qp[] = "CUST    (CUSTNO  = C00003)";
    const char *qa = "ACCT    (BAL     = ";
    unsigned char bal[5] = {0x00, 0x01, 0x23, 0x4F, ')'};
    char qacct[32];
    memcpy(qacct, qa, 19);
    memcpy(qacct + 19, bal, 5);
    CHECK(CBLTDLI(gu, pcb, io, qp, qacct, NULL) == (('G' << 8) | 'E'), "GU: sign F is not sign C bytewise");
    qacct[19 + 3] = 0x4C;
    CHECK(CBLTDLI(gu, pcb, io, qp, qacct, NULL) == 0, "GU with the stored bytes");
    CHECK(memcmp(pcb + 36, "C00003A001", 10) == 0, "packed qualification found A001");
    /* PLITDLI: parmcount first, then the address of the PCB pointer. */
    unsigned char three[4] = {0, 0, 0, 3};
    void *pcbptr = pcb;
    CHECK(PLITDLI(three, gn, &pcbptr, io) == 0, "PLITDLI GN");
    CHECK(memcmp(io, "A002", 4) == 0, "PLITDLI data");
    /* AIBTDLI: PCB by name. */
    unsigned char aib[128];
    memset(aib, 0, sizeof aib);
    memcpy(aib, "DFSAIB  ", 8);
    aib[11] = 128;
    memcpy(aib + 20, "DBPCB   ", 8);
    aib[47] = sizeof io; /* AIBOALEN */
    CHECK(AIBTDLI(gu, aib, io, q, NULL) == 0, "AIBTDLI GU");
    CHECK(aib[64] == 0 && aib[67] == 0, "AIB return code 0");
    /* C ABI 12 (docs/integration.md): AIBOAUSE the length returned, AIBRSA1 the PCB token
       (the first DB PCB: 2). */
    CHECK(aib[48] == 0 && aib[49] == 0 && aib[50] == 0 && aib[51] == 20, "AIBOAUSE: the CUST segment, BYTES=20");
    CHECK(aib[76] == 0 && aib[77] == 0 && aib[78] == 0 && aib[79] == 2, "AIBRSA1 token");
    CHECK(oliviadb_abi_version() == 16, "ABI version 16");
    /* AIBLEN below 128: X'104'/X'228' (Messages and Codes, Volume 4, IMS 15.5, chapter 19). */
    aib[11] = 64;
    CHECK(AIBTDLI(gu, aib, io, q, NULL) == -1 && aib[66] == 0x01 && aib[67] == 0x04 && aib[70] == 0x02 && aib[71] == 0x28, "AIBLEN too small");
    aib[11] = 128;
    /* A subfunction on GU (it takes none): X'104'/X'218'. */
    memcpy(aib + 12, "DBQUERY ", 8);
    CHECK(AIBTDLI(gu, aib, io, q, NULL) == -1 && aib[66] == 0x01 && aib[67] == 0x04 && aib[70] == 0x02 && aib[71] == 0x18, "AIBSFUNC on GU");
    memset(aib + 12, ' ', 8);
    /* No I/O area length on a call that returns data: X'104'/X'210'. */
    aib[47] = 0;
    CHECK(AIBTDLI(gu, aib, io, q, NULL) == -1 && aib[66] == 0x01 && aib[67] == 0x04 && aib[70] == 0x02 && aib[71] == 0x10, "AIBOALEN zero");
    aib[47] = sizeof io;
    memcpy(aib + 20, "NOSUCH  ", 8);
    CHECK(AIBTDLI(gu, aib, io, q, NULL) == -1 && aib[66] == 0x01 && aib[67] == 0x04, "AIB resource not found");
    /* A non-blank status: return code X'900', the reason code is not modified (Messages
       and Codes, Volume 4, GC19-4243-03, "AIB return and reason codes", 0900). */
    memcpy(aib + 20, "DBPCB   ", 8);
    unsigned char reason[4] = {0x00, 0x00, 0xAB, 0xCD};
    memcpy(aib + 68, reason, 4);
    char nf9[] = "CUST    (CUSTNO  = C00009)";
    CHECK(AIBTDLI(gu, aib, io, nf9, NULL) == (('G' << 8) | 'E'), "AIBTDLI GE");
    CHECK(aib[64] == 0 && aib[65] == 0 && aib[66] == 0x09 && aib[67] == 0x00, "AIB return code 0900");
    CHECK(memcmp(aib + 68, reason, 4) == 0, "AIB reason code not modified with 0900");
    /* INQY (docs/integration.md, "INQY"; Application Programming APIs, IMS 15.5, "INQY
       call", p.47-59). FIND on the DB PCB: AIBRSA1 its token (2), 0/0. */
    char inqy[] = "INQY";
    unsigned char big[512];
    memcpy(aib + 12, "FIND    ", 8);
    memset(aib + 76, 0, 4);
    CHECK(AIBTDLI(inqy, aib, big, NULL) == 0 && aib[79] == 2 && aib[67] == 0 && aib[71] == 0, "INQY FIND");
    /* PROGRAM on the I/O PCB: the program name (the PSB name) in 8 bytes, AIBOAUSE 8. */
    memcpy(aib + 12, "PROGRAM ", 8);
    memcpy(aib + 20, "IOPCB   ", 8);
    aib[46] = 2; aib[47] = 0; /* AIBOALEN 512 */
    CHECK(AIBTDLI(inqy, aib, big, NULL) == 0 && memcmp(big, "READPSB ", 8) == 0 && aib[51] == 8, "INQY PROGRAM");
    /* ENVIRON into 20 bytes: AG, X'100'/X'00C', AIBOALEN 20 (returned), AIBOAUSE 108 (needed). */
    memcpy(aib + 12, "ENVIRON ", 8);
    aib[46] = 0; aib[47] = 20;
    unsigned char *iopcb = oliviadb_pcb_address(p, 0);
    CHECK(AIBTDLI(inqy, aib, big, NULL) == (('A' << 8) | 'G') && status(iopcb) == (('A' << 8) | 'G'), "INQY ENVIRON AG");
    CHECK(aib[66] == 0x01 && aib[67] == 0x00 && aib[70] == 0x00 && aib[71] == 0x0C, "AG: X'100'/X'00C'");
    CHECK(aib[47] == 20 && aib[51] == 108 && memcmp(big + 12, "BATCH   ", 8) == 0, "AG: AIBOALEN 20, AIBOAUSE 108, partial data");
    /* DBQUERY: the DB PCB is available, blank in the I/O PCB and the DB PCB. */
    memcpy(aib + 12, "DBQUERY ", 8);
    pcb[10] = 'X';
    CHECK(AIBTDLI(inqy, aib, NULL) == 0 && status(iopcb) == ((' ' << 8) | ' ') && status(pcb) == ((' ' << 8) | ' '), "INQY DBQUERY");
    /* STAT through CBLTDLI (addresses only): the I/O area is the function's minimum, DBASU 72
       bytes, word 1 the count 17 (Application Programming, IMS 15.5, "Retrieving database
       statistics: the STAT call", p.140). */
    char stat[] = "STAT", dbasu[] = "DBASU    ";
    memset(big, 0xEE, sizeof big);
    CHECK(CBLTDLI(stat, pcb, big, dbasu, NULL) == 0 && big[3] == 17 && big[72] == 0xEE, "STAT DBASU");
    /* GUR through the AIB: X'104'/X'248', no IMS catalog database (Application Programming
       APIs, IMS 15.5, "GUR call", p.21-22). */
    char gur[] = "GUR ", hdr[] = "HEADER   ";
    memcpy(aib + 12, "        ", 8);
    CHECK(AIBTDLI(gur, aib, big, hdr, NULL) == -1 && aib[66] == 0x01 && aib[67] == 0x04 && aib[70] == 0x02 && aib[71] == 0x48, "GUR via AIB");
    /* INQY through CBLTDLI gets AD. */
    CHECK(CBLTDLI(inqy, iopcb, big, NULL) == (('A' << 8) | 'D'), "INQY through the PCB interface");
    memset(aib + 12, ' ', 8);
    memcpy(aib + 20, "DBPCB   ", 8);
    aib[46] = 0; aib[47] = sizeof io;
    /* Status codes. */
    char nf[] = "CUST    (CUSTNO  = C00009)";
    CHECK(CBLTDLI(gu, pcb, io, nf, NULL) == (('G' << 8) | 'E'), "GE");
    char bad[] = "NOSUCH   ";
    CHECK(CBLTDLI(gu, pcb, io, bad, NULL) == (('A' << 8) | 'C'), "AC");
    CHECK(status(pcb) == (('A' << 8) | 'C'), "status in PCB");
    /* A PCB address that is not the program's. */
    unsigned char fake[64];
    CHECK(CBLTDLI(gu, fake, io, q, NULL) == -1, "unknown PCB rejected");
    oliviadb_abort(p);
    oliviadb_close(s);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
