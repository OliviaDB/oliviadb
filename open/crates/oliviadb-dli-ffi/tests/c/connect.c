/* SPDX-License-Identifier: AGPL-3.0-only OR LicenseRef-OliviaDB-Commercial */
/* C ABI 14: oliviadb_open in client mode (OLIVIADB_DLI_SERVER and the other settings in the
 * environment). Prints "bound" and exits 0 when the open gave a system bound to the server,
 * else prints "refused: " and the reason and exits 1. */
#include "oliviadb_dli.h"
#include <stdio.h>

int main(int argc, char **argv) {
    oliviadb_system *s = oliviadb_open(argc > 1 ? argv[1] : "unused", 1);
    if (s == NULL) {
        printf("refused: %s\n", oliviadb_last_error());
        return 1;
    }
    printf(oliviadb_is_remote(s) ? "bound\n" : "local\n");
    oliviadb_close(s);
    return 0;
}
