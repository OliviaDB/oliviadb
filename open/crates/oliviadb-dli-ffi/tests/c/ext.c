/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* The extensions through the C ABI. argv[2] is the oliviadb_extensions() value the library
 * must report: 0 (liboliviadb_dli: Fast Path and HALDB refused, naming what is missing) or 15
 * (liboliviadb_dli_enterprise, registered when the library is loaded: a DEDB and a PHIDAM are
 * scheduled). Prints "ok" and exits 0 when every check holds. */
#include "oliviadb_dli.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *DEDB =
    "         DBD   NAME=FPDB,ACCESS=DEDB,RMNAME=OLVHASH1\n"
    "         AREA  DD1=FPAREA,SIZE=1024,ROOT=(10,5),UOW=(15,10)\n"
    "         SEGM  NAME=ACCT,PARENT=0,BYTES=12\n"
    "         FIELD NAME=(ANO,SEQ,U),BYTES=4,START=1,TYPE=C\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PHIDAM =
    "         DBD   NAME=PHDB,ACCESS=PHIDAM\n"
    "         SEGM  NAME=CUST,PARENT=0,BYTES=8\n"
    "         FIELD NAME=(CNO,SEQ,U),BYTES=4,START=1,TYPE=C\n"
    "         DBDGEN\n         FINISH\n         END\n";
static const char *PSBS[2] = {
    "         PCB   TYPE=DB,DBDNAME=FPDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=ACCT,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=FPPSB\n         END\n",
    "         PCB   TYPE=DB,DBDNAME=PHDB,PROCOPT=A,KEYLEN=4\n"
    "         SENSEG NAME=CUST,PARENT=0\n         PSBGEN LANG=COBOL,PSBNAME=PHPSB\n         END\n",
};

static int fails = 0;
#define CHECK(c, msg) do { if (!(c)) { printf("FAIL: %s (%s)\n", msg, oliviadb_last_error()); fails++; } } while (0)

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    unsigned want = (unsigned)atoi(argv[2]);
    CHECK(oliviadb_abi_version() >= 8, "ABI version 8");
    CHECK(oliviadb_extensions() == want, "oliviadb_extensions");
    oliviadb_system *s = oliviadb_open(argv[1], 0);
    CHECK(s != NULL, "open");
    if (!s) return 1;
    CHECK(oliviadb_define(s, DEDB, strlen(DEDB)) == 0, "define DEDB");
    CHECK(oliviadb_define(s, PHIDAM, strlen(PHIDAM)) == 0, "define PHIDAM");
    for (int i = 0; i < 2; i++) CHECK(oliviadb_define(s, PSBS[i], strlen(PSBS[i])) == 0, "define PSB");
    int parts = oliviadb_define_partitions(s, "INIT.DB DBD(PHDB) TYPHALDB\nINIT.PART DBD(PHDB) PART(PHDB1) KEYSTRNG(X'FF')\n", OLIVIADB_RUNTIME_ASCII_BE);
    oliviadb_program *fp = oliviadb_schedule(s, "FPPSB", OLIVIADB_RUNTIME_ASCII_BE);
    const char *fp_err = fp ? "" : oliviadb_last_error();
    char fp_msg[512];
    snprintf(fp_msg, sizeof fp_msg, "%s", fp_err);
    oliviadb_program *hd = oliviadb_schedule(s, "PHPSB", OLIVIADB_RUNTIME_ASCII_BE);
    if (want == 0) {
        CHECK(parts == -1, "partitions refused");
        CHECK(fp == NULL && strstr(fp_msg, "Fast Path extension") != NULL, "DEDB refused naming the extension");
        CHECK(hd == NULL && strstr(oliviadb_last_error(), "HALDB extension") != NULL, "PHIDAM refused naming the extension");
        CHECK(oliviadb_load_msdbinit(s, "", 0, OLIVIADB_RUNTIME_EBCDIC) == -1 && strstr(oliviadb_last_error(), "OliviaDB Enterprise") != NULL, "MSDBINIT refused");
        CHECK(oliviadb_apply_capture_log(s, "", 0, OLIVIADB_RUNTIME_EBCDIC, NULL) == -1 && strstr(oliviadb_last_error(), "IMS log") != NULL, "capture refused");
        CHECK(oliviadb_set_haldb_control(s, "") == -1 && strstr(oliviadb_last_error(), "HALDB") != NULL, "control statements refused");
    } else {
        CHECK(parts == 1, "partitions defined");
        CHECK(fp != NULL, "DEDB scheduled");
        CHECK(hd != NULL, "PHIDAM scheduled");
        CHECK(oliviadb_set_haldb_control(s, "") == 0, "control statements");
        if (fp) oliviadb_terminate(fp);
        if (hd) oliviadb_terminate(hd);
    }
    oliviadb_close(s);
    if (fails) return 1;
    printf("ok\n");
    return 0;
}
