/* SPDX-License-Identifier: Apache-2.0 */
/*
 * OliviaDB DL/I entry points, C ABI.
 *
 * A host (a COBOL or PL/I runtime, a test driver) opens a system, imports DBD and PSB
 * source, schedules a program and makes the program's DL/I calls through the
 * IMS-style entry points or through oliviadb_dli_call. PCB masks live in storage owned by
 * OliviaDB for the life of the scheduled program; oliviadb_pcb_address gives their addresses,
 * which the host passes to the program as its PCB list (index 0 is the I/O PCB).
 *
 * Argument count of CBLTDLI, CEETDLI, ASMTDLI and AIBTDLI: (1) an optional leading
 * parmcount (address of a fullword, 1..18) as IMS allows; otherwise (2) the count set
 * with oliviadb_set_argc just before the call (consumed by that call); otherwise (3) the
 * number of arguments of the GnuCOBOL CALL that is running, which the library asks libcob
 * (cob_get_num_params, found at run time, no link dependency) when the process has it, or
 * of the gcobol (GCC COBOL) CALL, which libgcobol holds in __gg__call_parameter_count;
 * otherwise (4) the arguments end at the first NULL pointer, which the host must then pass.
 * A C host in a process that has libcob or libgcobol loaded must use (1) or (2): their count
 * is the one of the last COBOL CALL. The library also exports cbltdli, ceetdli, asmtdli,
 * plitdli and aibtdli, the names gcobol gives these CALLs by default. PLITDLI
 * always takes the parmcount first and the address of a PCB pointer.
 *
 * Return value of the entry points (CBLTDLI called from a COBOL CALL of the process's COBOL
 * run time returns 0 for a status code too: IMS's COBOL interface routine does not return the
 * status as its result, and GnuCOBOL would put it in RETURN-CODE; the status is in the PCB): 0 when the status code is blank, otherwise the two
 * status characters (ISO-8859-1) as (s[0] << 8) | s[1]; -1 when the call could not be
 * attributed to a scheduled program or PCB (see oliviadb_last_error); -2 when the call ended
 * the program abnormally (ROLL: U0778, deadlock victim: U0777; see oliviadb_abend_code; the
 * unit of work is backed out, end the program with oliviadb_abort); -3 when the call needs a
 * lock another program holds (nothing was done; retry the call later).
 *
 * System service calls on the I/O PCB (CHKP, XRST, ROLL, ROLB, ROLS, SETS, SETU, SYNC,
 * INIT, LOG, DEQ) take their argument sizes from the call's own length fields.
 */
#ifndef OLIVIADB_DLI_H
#define OLIVIADB_DLI_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct oliviadb_system oliviadb_system;
typedef struct oliviadb_program oliviadb_program;

/* Program storage representation. */
#define OLIVIADB_RUNTIME_EBCDIC   0 /* EBCDIC (CP037), big-endian binary: byte for byte as on the source system */
#define OLIVIADB_RUNTIME_ASCII_BE 1 /* ASCII, big-endian binary */
#define OLIVIADB_RUNTIME_ASCII_LE 2 /* ASCII, little-endian binary */

/* Open (or create) the databases stored in directory dir. sync=1: every commit is
 * durable when it returns. NULL on error. */
oliviadb_system *oliviadb_open(const char *dir, int sync);
/* Release the handle. Programs still scheduled keep the system open until they end. */
void oliviadb_close(oliviadb_system *sys);

/* Import DBDGEN or PSBGEN source text (kind is told by its statements). 0 on success. */
int oliviadb_define(oliviadb_system *sys, const char *source, size_t len);
/* Import every *.dbd and *.psb file of a directory. 0 on success. */
int oliviadb_load_library(oliviadb_system *sys, const char *dir);

/* Schedule a program with PSB psb. NULL on error. */
oliviadb_program *oliviadb_schedule(oliviadb_system *sys, const char *psb, int runtime);
/* Number of PCBs in the program's list (the I/O PCB plus the PSB's PCBs). */
int oliviadb_pcb_count(const oliviadb_program *prog);
/* Address of PCB i (0 = I/O PCB), valid until the program ends. */
void *oliviadb_pcb_address(oliviadb_program *prog, int i);
/* Bytes of the I/O area OliviaDB may read or write for calls on PCB i (the longest segment). */
size_t oliviadb_io_size(const oliviadb_program *prog, int i);
/* End the program normally (commit) or abnormally (discard). Both free prog. */
int oliviadb_terminate(oliviadb_program *prog);
void oliviadb_abort(oliviadb_program *prog);

/* The program that entry-point calls made by this thread go to. */
void oliviadb_set_current(oliviadb_program *prog);
/* Argument count of the next entry-point call made by this thread. */
void oliviadb_set_argc(int argc);

/* Explicit call: argv[0] function, argv[1] PCB, argv[2] I/O area, argv[3..] SSAs. */
int oliviadb_dli_call(oliviadb_program *prog, int argc, void *const *argv);

/* IMS-style entry points (see the argument rules above). C ABI 13: CBLTDLI and the others
 * also take calls that do not use the variadic convention (a GnuCOBOL CALL); on Apple arm64,
 * where the two conventions differ, a variadic C caller goes to the variadic twin
 * oliviadb_<NAME>_va, which the defines below choose, so C sources call CBLTDLI everywhere.
 * C hosts built for Apple arm64 against an older header must be rebuilt. The library reads
 * only the argument slots below the count the rules above give. */
int oliviadb_CBLTDLI_va(void *arg0, ...);
int oliviadb_CEETDLI_va(void *arg0, ...);
int oliviadb_ASMTDLI_va(void *arg0, ...);
int oliviadb_PLITDLI_va(void *parmcount, ...);
int oliviadb_AIBTDLI_va(void *arg0, ...);
#if defined(__APPLE__) && defined(__aarch64__)
#define CBLTDLI oliviadb_CBLTDLI_va
#define CEETDLI oliviadb_CEETDLI_va
#define ASMTDLI oliviadb_ASMTDLI_va
#define PLITDLI oliviadb_PLITDLI_va
#define AIBTDLI oliviadb_AIBTDLI_va
#else
int CBLTDLI(void *arg0, ...);
int CEETDLI(void *arg0, ...);
int ASMTDLI(void *arg0, ...);
int PLITDLI(void *parmcount, ...);
int AIBTDLI(void *arg0, ...);
#endif

/* Randomizing module for HDAM: return (block, anchor point), both 1-based. */
typedef void (*oliviadb_randomizer_fn)(const unsigned char *key, size_t len, uint32_t anchors,
                                  uint32_t blocks, uint32_t *block_out, uint32_t *anchor_out);
/* Register a randomizer under the module name DBDs use (before the DBD is first used). */
int oliviadb_register_randomizer(oliviadb_system *sys, const char *name, oliviadb_randomizer_fn fn);

/* ---- ABI version 2 (version 1 functions above keep working) ---------------------- */

/* 23 for this library (docs/integration.md lists what each version added; version 13: fixed-arity callers). */
int oliviadb_abi_version(void);

/* Length of PCB i's mask (I/O PCB: 48; DB PCB: 36 + KEYLEN). */
size_t oliviadb_mask_len(const oliviadb_program *prog, int i);
/* Fill a host-owned mask (at least oliviadb_mask_len bytes) as at program start. */
int oliviadb_mask_init(const oliviadb_program *prog, int i, void *mask, size_t len);
/* Let the IMS-style entry points accept this host-owned mask as PCB i. */
int oliviadb_register_mask(oliviadb_program *prog, int i, void *mask, size_t len);

/* An argument with its length. */
typedef struct {
    void *ptr;
    size_t len;
} oliviadb_arg;

/* Explicit call on PCB pcb (0 = I/O PCB, 1.. = the PSB's PCBs) with mask storage
 * (mask_len bytes; NULL: the library's own mask) and the arguments after the PCB with
 * their lengths: database calls take the I/O area then the SSAs; system service calls
 * take their argument areas (CHKP symbolic: io-length, io-area, area-length, area, ...;
 * SETS/ROLS: io-area, token; XRST writes the save areas back). Return values as for the
 * entry points. */
int oliviadb_call(oliviadb_program *prog, int pcb, const void *func, void *mask, size_t mask_len, const oliviadb_arg *args,
             int nargs);

/* RMNAME parameters of a DBD. */
typedef struct {
    uint32_t anchors; /* root anchor points per block */
    uint32_t blocks;  /* relative blocks in the root addressable area */
    uint32_t bytes;   /* maximum bytes of a database record in the root addressable area */
} oliviadb_rmname;

/* Randomizing module, version 2: ctx as registered, the module name the DBD uses, the
 * key; return 0 and set block and anchor point (1-based), or non-zero for a failure (the
 * call then gets status AO; oliviadb_last_error tells why). */
typedef int (*oliviadb_randomizer2_fn)(void *ctx, const char *module, const unsigned char *key, size_t len,
                                  const oliviadb_rmname *rm, uint32_t *block_out, uint32_t *anchor_out);
/* Register under a module name; "*" serves every module name not registered itself. */
int oliviadb_register_randomizer2(oliviadb_system *sys, const char *name, oliviadb_randomizer2_fn fn, void *ctx);

/* Definitions on demand: kind 0 = DBD, 1 = PSB. Return 0 and point text/len at the
 * source (valid until the callback returns), or non-zero if there is none. Called when a
 * PSB, database, index database or related database is needed and was not defined. */
typedef int (*oliviadb_resolver_fn)(void *ctx, int kind, const char *name, const char **text, size_t *len);
int oliviadb_set_resolver(oliviadb_system *sys, oliviadb_resolver_fn fn, void *ctx);

/* Keep database dbd (and its secondary indexes) in the store at path, e.g. the data set
 * a step's DD names; before the database's first use. Unmapped databases related to a
 * mapped one (logical relationships, logical DBD sources, index databases) follow it. A
 * unit of work that spans stores commits atomically. */
int oliviadb_map_database(oliviadb_system *sys, const char *dbd, const char *path);

/* Unload a database to a portable file (spec/unload-format.md) / reload one; the
 * segment count, or -1. */
int64_t oliviadb_export(oliviadb_system *sys, const char *dbd, const char *path);
int64_t oliviadb_import(oliviadb_system *sys, const char *dbd, const char *path, int runtime);

/* ---- ABI version 21: unit tests of programs --------------------------------------- */

/* For a test framework that runs the program under test in one process, test case after test
 * case (a COBOL Check run, say): open the store dir once (the same dir again reuses it; no
 * durable commits), read the DBD and PSB sources of library into it (NULL: none), end the
 * program an earlier call scheduled (its changes are discarded), schedule psb with the data
 * representation runtime, make it the program this thread's CBLTDLI calls go to, and return it
 * (oliviadb_pcb_address gives its PCBs). NULL on error (oliviadb_last_error). */
oliviadb_program *oliviadb_test_schedule(const char *dir, const char *library, const char *psb, int runtime);
/* Between test cases: back out what the test program changed and set every PCB's position back
 * to the start of its database, so the next case sees the data the suite loaded. Nothing is
 * committed. 0, or -1 when no test program is scheduled. */
int oliviadb_test_reset(void);
/* End the test program (changes discarded) and close the test system. 0. */
int oliviadb_test_end(void);

/* ---- ABI version 20 ------------------------------------------------------------- */

/* Replace the whole content of database dbd with count segments given in hierarchic sequence
 * (segments[i]: the segment's name; images[i], lens[i]: its image; the keys are those of the
 * images' sequence fields), as one unit of work: the input is validated first with the database
 * untouched, then the old segments and the index entries they own are removed and the new ones
 * written in one atomic commit (an error leaves the old content). check_only non-zero: validate
 * only, write nothing. Returns the segment count, or -1 (oliviadb_last_error). Other programs
 * scheduled on the store may go on; their next call sees the new content. Not in client mode. */
int64_t oliviadb_replace_records(oliviadb_system *sys, const char *dbd, size_t count, const char *const *segments,
                            const unsigned char *const *images, const size_t *lens, int runtime, int check_only);

/* One committed segment of oliviadb_export_records (valid until fn returns); a non-zero
 * return stops the walk and fails the call. */
typedef int (*oliviadb_record_fn)(void *ctx, const char *segment, const unsigned char *image, size_t len);
/* Hand every committed segment of database dbd, in hierarchic sequence, to fn; the segment
 * count, or -1. Not in client mode. */
int64_t oliviadb_export_records(oliviadb_system *sys, const char *dbd, oliviadb_record_fn fn, void *ctx);

/* Data sets of GSAM and HSAM/SHSAM databases. A DD name refers to the data set of the
 * same name unless set: oliviadb_set_dd(sys, dd, NULL) makes it a dummy. Settings apply to
 * programs scheduled afterwards. GSAM input reads DD1, output (PROCOPT L/I) rewrites DD2;
 * an HSAM load writes DD2, other HSAM PCBs read DD1. */
int oliviadb_set_dd(oliviadb_system *sys, const char *dd, const char *dataset);
int oliviadb_clear_dds(oliviadb_system *sys);
/* Replace a data set with count fixed-length records / copy its records out (returns the
 * record count; as many as fit in buflen are copied). Not for GSAM RECFM=V, VB or U data
 * sets, whose records keep their own lengths: use oliviadb_dataset_write_v / _read_v (a PCB
 * on an input given fixed-length is refused at schedule; reading such output fixed-length
 * returns -1 when a record's length differs from reclen). */
int oliviadb_dataset_write(oliviadb_system *sys, const char *name, const void *data, size_t reclen, size_t count);
int64_t oliviadb_dataset_read(oliviadb_system *sys, const char *name, void *buf, size_t buflen, size_t reclen);
/* Variable-length records in RDW form (2-byte big-endian length including the 4-byte
 * RDW, 2 zero bytes, data): write a whole data set; read returns the bytes all records
 * need and copies the whole records that fit. HSAM/SHSAM data sets hold one record per
 * segment in hierarchic sequence: segment code (1-based, DBD order), then the data. */
int oliviadb_dataset_write_v(oliviadb_system *sys, const char *name, const void *data, size_t len);
int64_t oliviadb_dataset_read_v(oliviadb_system *sys, const char *name, void *buf, size_t buflen);

/* ---- Online use (ABI version 3) ----------------------------------------------------
 * One system may serve several scheduled programs from several host threads; each call
 * holds the system's lock for its duration and never waits inside: a call that needs a
 * lock another program holds returns -3 (nothing done; retry it later), a deadlock victim
 * gets BC after INIT STATUS GROUPB (backed out) or ends abnormally (-2, U0777). A program
 * is used by one thread at a time. Callbacks (resolver, randomizers) run under the lock
 * and must not call back into the library. */

/* Sync point for a program that goes on: commit, release locks, keep it scheduled
 * (positions reset, as after SYNC). Backout: discard uncommitted updates, release locks,
 * keep it scheduled. */
int oliviadb_sync(oliviadb_program *prog);
int oliviadb_backout(oliviadb_program *prog);
/* Lock granularity: 0 = database record (default), 1 = segment (ancestors shared). */
int oliviadb_set_lock_level(oliviadb_system *sys, int level);
/* Online region: ROLB backs out and goes on (batch regions get AD). */
int oliviadb_set_online(oliviadb_system *sys, int online);
/* Mark a database unavailable (1) or available (0): calls on it get BA after INIT STATUS
 * GROUPA or GROUPB; without, the program ends abnormally (U3303) and is backed out. */
int oliviadb_set_unavailable(oliviadb_system *sys, const char *dbd, int unavailable);

/* Code page 037 helpers, in place. */
void oliviadb_to_ebcdic(unsigned char *buf, size_t len);
void oliviadb_from_ebcdic(unsigned char *buf, size_t len);

/* Abend code of a program a call ended abnormally ("U0778"), or NULL; valid until the
 * next call of this function on the same thread. */
const char *oliviadb_abend_code(const oliviadb_program *prog);

/* ABI version 4: replica building blocks. Data are given in memory: MSDBINIT records one
 * after the other; an HD unload data set or IMS log records with their record descriptor
 * words. Counts, or -1 (oliviadb_last_error). An HD unload without a segment does not
 * empty a database that holds segments (-1; `oliviadb-migrate load --replace --allow-empty`
 * does), nor does one with a record of another length than the DBD's load. */
int64_t oliviadb_load_msdbinit(oliviadb_system *sys, const void *data, size_t len, int runtime);
int64_t oliviadb_load_hd_unload(oliviadb_system *sys, const char *dbd, const void *data, size_t len, int runtime);
/* Committed units of work of a log with data capture records (DBD EXIT=(*,...,LOG)):
 * units applied; *pending (if not NULL) gets the changes after the last commit point. */
int64_t oliviadb_apply_capture_log(oliviadb_system *sys, const void *data, size_t len, int runtime, uint64_t *pending);
/* ABI 24: like oliviadb_apply_capture_log, and *mismatches (if not NULL) gets the count
 * of changes that found the copy different (an insert of a segment already there, or a
 * replace or delete of one not there). */
int64_t oliviadb_apply_capture_log2(oliviadb_system *sys, const void *data, size_t len, int runtime, uint64_t *pending, uint64_t *mismatches);
/* Version of database dbd as of source time `time` (store clock): 1 and *version, 0 when
 * none applied that early, -1 on error. */
int oliviadb_version_at(oliviadb_system *sys, const char *dbd, uint64_t time, uint64_t *version);
/* A read-only program seeing the databases at `version` (updates get AM). */
oliviadb_program *oliviadb_schedule_at(oliviadb_system *sys, const char *psb, int runtime, uint64_t version);
/* Keep versions from `version` on for oliviadb_schedule_at; older ones may be dropped. */
int oliviadb_retain_versions_from(oliviadb_system *sys, uint64_t version);

/* ABI version 5: HALDB. Partition definitions as DBRC command text (INIT.DB ... TYPHALDB,
 * INIT.PART ... KEYSTRNG(...)): number of databases defined, or -1. HALDB control
 * statements (HALDB PCB=(nnn,partition)) for programs scheduled afterwards; NULL clears.
 * A partition selection exit: sets *partition_id (1-based, INIT.PART order; 0: none, the
 * call gets FM) and returns 0, non-zero for a failure. */
int oliviadb_define_partitions(oliviadb_system *sys, const char *text, int runtime);
int oliviadb_set_haldb_control(oliviadb_system *sys, const char *text);
typedef int (*oliviadb_partition_selector_fn)(void *ctx, const unsigned char *key, size_t len, int *partition_id);
int oliviadb_register_partition_selector(oliviadb_system *sys, const char *name, oliviadb_partition_selector_fn fn, void *ctx);

/* ABI version 6: layouts (spec/schema.md 4). Register a layout (JSON, with or without
 * "source") for a node type of database dbd: its local number, the same for the same
 * layout, or -1. Make a layout the default of a segment type (program NULL) or bind it to
 * a program's writes; whether this node registers (0: a standby or promoted standby,
 * registration refused until it is replicated). A program's name for its bindings
 * (default: the PSB name); the layout (0: none) and variant (-1: none) the next call's
 * writes of a segment type record; the JSON export. Stored versions carry the writer's layout outside the
 * segment bytes: I/O areas are unchanged. */
int64_t oliviadb_register_layout(oliviadb_system *sys, const char *dbd, const char *json, size_t len);
int oliviadb_set_segment_layout(oliviadb_system *sys, const char *program, const char *dbd, const char *segment, uint32_t number);
int oliviadb_set_layout_registration(oliviadb_system *sys, int allowed);
int oliviadb_set_program_name(oliviadb_program *prog, const char *name);
int oliviadb_set_write_layout(oliviadb_program *prog, const char *segment, uint32_t layout, int32_t variant);
/* Database dbd as of version (UINT64_MAX: latest) as JSON lines to file path, one per
 * database record, each segment decoded by its writer's layout: the segment count, or -1. */
int64_t oliviadb_export_json(oliviadb_system *sys, const char *dbd, uint64_t version, const char *path);
/* Database dbd to file path in unload format version 2 (spec/unload-format.md: the writer
 * layouts kept; oliviadb_import reads versions 1 and 2): the segment count, or -1. */
int64_t oliviadb_export_layouts(oliviadb_system *sys, const char *dbd, const char *path);

/* ABI version 7: schedule the program of a DL/I batch step with its BKO= setting (bko
 * nonzero: BKO=Y) and whether its log is on disk (disk_log nonzero). Dynamic backout needs
 * both (IMS System Definition, "BKO= parameter for procedures": the default is N, Y applies
 * only with the log on DASD): a ROLB without an I/O area, SETS and ROLS then back out,
 * otherwise they get AL. oliviadb_schedule schedules as BKO=N. NULL on error. */
oliviadb_program *oliviadb_schedule_batch(oliviadb_system *sys, const char *psb, int runtime, int bko, int disk_log);

/* ABI version 8: the extensions this library has, as bits. This library (liboliviadb_dli) has
 * the full-function DL/I layer only and returns 0; the OliviaDB Enterprise DL/I library
 * (liboliviadb_dli_enterprise, the same functions) adds them. Without a bit, the functions of
 * that extension return -1 with oliviadb_last_error naming what is missing, and its databases
 * are refused when first used (oliviadb_schedule returns NULL). */
#define OLIVIADB_EXT_FAST_PATH  1u /* DEDB, MSDB, the FLD call */
#define OLIVIADB_EXT_HALDB      2u /* oliviadb_define_partitions, oliviadb_set_haldb_control, oliviadb_register_partition_selector; PHDAM, PHIDAM, PSINDEX */
#define OLIVIADB_EXT_CAPTURE    4u /* oliviadb_apply_capture_log */
#define OLIVIADB_EXT_IMS_UNLOAD 8u /* oliviadb_load_msdbinit, oliviadb_load_hd_unload */
uint32_t oliviadb_extensions(void);

/* ABI version 9: version 8 under the product's name OliviaDB. Every function is
 * oliviadb_* (was hdb_*), the macros OLIVIADB_* (were HDB_*), this header oliviadb_dli.h
 * (was hdb_dli.h), the libraries liboliviadb_dli and liboliviadb_dli_enterprise (were
 * libhdbdli and libhdbdli_enterprise). Arguments, results and behaviour are unchanged. */

/* ABI version 10: the local call path. A program on the node of a DL/I server
 * (oliviadb serve --local SOCKET) calls through shared memory instead of running DL/I in
 * this process; program storage is in the server's character set. Masks live in host
 * storage. Return values as oliviadb_call (0, the status characters, -1, -3 when a lock
 * was not granted within the server's lock wait: nothing done, retry), and
 * OLIVIADB_LOCAL_LOST when the server died: the unit of work since the last sync point,
 * the positions and the locks are gone (oliviadb_last_error says what was in flight); after
 * a sync point or term answered OLIVIADB_LOCAL_LOST, reconnect and ask oliviadb_local_outcome
 * whether it committed. A server that cannot tell (a failed log sync at the commit) answers
 * LOST too; oliviadb_local_outcome then fails until the freeze is lifted or it restarts. */
typedef struct oliviadb_local oliviadb_local;
#define OLIVIADB_LOCAL_WAKE 0 /* sleep between calls (a byte over the socket each way) */
#define OLIVIADB_LOCAL_POLL 1 /* spin on the call slot: the lowest latency */
#define OLIVIADB_LOCAL_LOST (-5)
/* Attach at the server's socket. NULL on error. */
oliviadb_local *oliviadb_local_connect(const char *socket, int mode);
/* Schedule a program; returns the number of PCBs (the I/O PCB and the PSB's), -1, LOST. */
int oliviadb_local_schedule(oliviadb_local *c, const char *psb);
/* Length of PCB i's mask (0 = I/O PCB); fill host storage with its initial content. */
size_t oliviadb_local_mask_len(const oliviadb_local *c, int i);
int oliviadb_local_mask_init(const oliviadb_local *c, int i, void *mask, size_t len);
/* A DL/I call: args are the I/O area then the SSAs (database calls), or the call's
 * argument areas (system service calls on PCB 0). */
int oliviadb_local_call(oliviadb_local *c, int pcb, const void *func, void *mask, size_t mask_len, const oliviadb_arg *args,
                        int nargs);
/* Commit the unit of work; end the program (committed); back out to the last sync point. */
int oliviadb_local_sync(oliviadb_local *c);
int oliviadb_local_term(oliviadb_local *c);
int oliviadb_local_backout(oliviadb_local *c);
/* After the server's death: attach again (same session; schedule again), then ask whether
 * the sync point that went unanswered committed (1) or not (0). */
int oliviadb_local_reconnect(oliviadb_local *c);
int oliviadb_local_outcome(oliviadb_local *c);
/* Detach (a program still scheduled is backed out by the server). */
void oliviadb_local_close(oliviadb_local *c);

/* ABI version 11: exit routines named in a DBD. An index maintenance exit routine (XDFLD
 * EXTRTN=) is registered before its database is first used; it gets ctx, its name, the
 * indexed segment's and the XDFLD's names, the index entry (search then subsequence
 * fields) and the index source segment, and returns 0 to keep the entry, 4 to suppress it;
 * anything else fails the call that changed the source (status AO, no effect). A database
 * whose routine is not registered is not opened. A segment edit/compression routine
 * (COMPRTN=) is accepted only when declared compression-only (segments are stored as
 * programs see them); Data Capture exit routines (EXIT=name) are refused, EXIT=* is
 * accepted. */
typedef int (*oliviadb_index_exit_fn)(void *ctx, const char *exit, const char *segment, const char *xdfld,
                                      const unsigned char *entry, size_t entry_len, const unsigned char *source,
                                      size_t source_len);
int oliviadb_register_index_exit(oliviadb_system *sys, const char *name, oliviadb_index_exit_fn fn, void *ctx);
int oliviadb_declare_compression_only(oliviadb_system *sys, const char *name);

/* ABI version 14: client mode (spec/dli-programs.md). With OLIVIADB_DLI_SERVER set
 * (host:port: the native protocol over TLS; unix:/path: a Unix socket of the server's host),
 * oliviadb_open returns a system bound to that DL/I server instead of opening a store: the
 * programs' calls run in the server, isolated from the other programs there, and the entry
 * points, schedule, terminate, abort, sync and backout work as in process. The credential is
 * OLIVIADB_DLI_KEY or OLIVIADB_DLI_KEY_FILE; OLIVIADB_DLI_CA_FILE and OLIVIADB_DLI_SERVER_NAME
 * for TLS; OLIVIADB_DLI_STORE the store when the server serves several; OLIVIADB_DLI_READ_AHEAD
 * the most GN/GNP calls the server runs ahead (default 1024, 0 off). oliviadb_define and
 * oliviadb_load_library check the sources against the server's library (the same source
 * hash; -1 naming the member otherwise). Functions that act on the local engine (randomizers,
 * exits, resolvers, data sets, mapping, layout registration other than oliviadb_call_layout,
 * unload, replicas, HALDB) return -1 in client mode. A call whose connection ended returns OLIVIADB_LOST: the unit of work since the last
 * commit point is backed out in the server; after a commit point that answered LOST,
 * oliviadb_outcome connects again and says whether it committed (1) or not (0). */
#define OLIVIADB_LOST (-5)
oliviadb_system *oliviadb_connect(const char *address, const char *options_json);
int oliviadb_is_remote(const oliviadb_system *sys);
int oliviadb_outcome(oliviadb_system *sys);
/* ABI 24. The same for one program: program is its oliviadb_program_id, taken while it lived
 * (oliviadb_terminate frees the program). 1 committed, 0 not, -1 no such program. Use it when
 * a host has several programs: oliviadb_outcome answers for the calling thread's lost commit
 * point, and returns -1 rather than choose between two programs. */
int oliviadb_program_outcome(oliviadb_system *sys, uint64_t program);

/* ABI version 15. oliviadb_set_bmp: the program runs as a BMP of an online system (it may
 * use DEDBs and MSDBs, which a DB batch program cannot: their calls get AO; one that ends with
 * Fast Path calls after its last sync point ends abnormally: oliviadb_terminate returns -1 and
 * oliviadb_last_error names the abend code). Not in client mode.
 * oliviadb_register_partition_selector2: a partition selection exit that also gives the
 * order sequential processing visits the partitions in: next(ctx, id, &next_id) sets the
 * partition after `id` (0: the first is asked for), 0 at the end; non-zero is a failure. */
int oliviadb_set_bmp(oliviadb_program *prog, int on);

/* ABI version 22, for a COBOL program without a PCB list (PROCEDURE DIVISION without PCB masks
 * in USING: oliviadb-cobc --pcb-from-library). oliviadb_program_pcb: the address of PCB n (from
 * 1) of the current program's list; `number` is a binary fullword in the program's byte order,
 * `*address` is NULL when n is outside the list; 0 or -1. oliviadb_set_pcb_list: the host says
 * whether number 1 is the I/O PCB (io_pcb non-zero, the default: a BMP, or CMPAT=YES) or the
 * first database PCB. */
int oliviadb_program_pcb(const void *number, void **address);
int oliviadb_set_pcb_list(oliviadb_program *prog, int io_pcb);
/* OliviaDB's own randomizing module OLVHASH1 under `name` ("*": every module not registered
 * by its own name); a DBD whose module is registered neither way is refused when first used. */
int oliviadb_register_olvhash1(oliviadb_system *sys, const char *name);
typedef int (*oliviadb_partition_next_fn)(void *ctx, int partition_id, int *next_id);
int oliviadb_register_partition_selector2(oliviadb_system *sys, const char *name, oliviadb_partition_selector_fn fn, oliviadb_partition_next_fn next, void *ctx);

/* ABI version 16. A call site's layout: the layout (JSON, spec/schema.md 4.1) of the I/O area
 * of the program's next call through database PCB `pcb` (1: the PSB's first database PCB), its
 * "source" naming the copybook the host compiled the area from, with its "text". It is
 * registered in the registry of that PCB's database (the same layout keeps its number; the text
 * is kept once under its SHA-256) and the next call's writes of its node type record it with
 * `variant` (-1: none), as oliviadb_set_write_layout does. Also in client mode: the server
 * registers it (spec/dli-programs.md 3.5). The layout's local number, or -1. */
int64_t oliviadb_call_layout(oliviadb_program *prog, int pcb, const char *json, size_t len, int32_t variant);

/* ABI 17, client mode only: an ordered group on one database PCB. Either ISRTs, or
 * REPL/DLET followed by GHU/GHN/GHNP. Calls run until the first nonblank status or
 * failure; no implicit commit. Each member has 1..64 argument areas (I/O then SSAs),
 * all with explicit lengths. Inputs are copied before any call. The writable I/O
 * areas, masks and call descriptors must not overlap. The mask is updated through the last call.
 * The return is the number of results (1..count, count <= 4096); only these members'
 * I/O areas, status (as from oliviadb_call), and optional result_mask (mask_len bytes)
 * are written. A negative return is a group/transport failure, not a member status.
 * On loss do not retry the group; normal client-loss backout rules apply. */
typedef struct {
    unsigned char func[4];
    const oliviadb_arg *args;
    size_t nargs;
    void *result_mask;
    int status;
} oliviadb_group_call;
int oliviadb_call_group(oliviadb_program *prog, int pcb, void *mask, size_t mask_len,
                       oliviadb_group_call *calls, size_t count);

/* ABI 18, client mode only: oliviadb_call_group for a group of ISRTs, one REPL or one DLET,
 * closed by a commit point in the same request (dli_call_group=2, spec/dli-programs.md 3.7).
 * When every member returned a blank status the server makes the commit point oliviadb_sync
 * makes, durable before it answers, and *committed is 1; when a member stopped the group
 * *committed is 0 and nothing was committed (the program decides what comes next). The
 * results are as oliviadb_call_group's. -5 (OLIVIADB_LOST) is a commit point's: ask
 * oliviadb_outcome, never repeat the group. A server that did not offer dli_call_group=2
 * is refused (-1) before anything is sent. */
int oliviadb_call_group_sync(oliviadb_program *prog, int pcb, void *mask, size_t mask_len,
                             oliviadb_group_call *calls, size_t count, int *committed);

/* ABI 19, client mode only: independent retrievals through distinct database PCBs in one
 * request (dli_call_reads=1, spec/dli-programs.md 3.8). 2..64 members, each a GU, GN or GNP
 * (not a get-hold) through its own full-function database PCB, each PCB once. Each member has
 * its PCB number, its mask (mask_len bytes, read and updated in place) and its argument areas
 * (I/O area first, then SSAs; 0..64), with explicit lengths. The calls run in member order as
 * the same calls issued one by one would: a member's nonblank status does not stop the others.
 * Returns the number of members that ran (fewer than count only when the program ended
 * abnormally or the server refused a member, the last one's status -2 or -1), each member's
 * status (as from oliviadb_call_group), I/O area and mask written; a negative return is a
 * request-level failure (-5, OLIVIADB_LOST: the positions of the PCBs are then unknown, never
 * repeat the request). A server that did not offer dli_call_reads is refused (-1) before
 * anything is sent. */
typedef struct {
    int pcb;
    unsigned char func[4];
    void *mask;
    size_t mask_len;
    const oliviadb_arg *args;
    size_t nargs;
    int status;
} oliviadb_read_call;
int oliviadb_call_reads(oliviadb_program *prog, oliviadb_read_call *calls, size_t count);

/* Message of the last failure in this thread (valid until the next call). Each DL/I call
 * clears it when it begins: after a call it is that call's message or empty. */
const char *oliviadb_last_error(void);

/* ---- ABI version 23: who blocks a call that returned -3 ----------------------------
 * A host that looks these two up at run time checks oliviadb_abi_version() >= 23 first; a
 * host that links them needs a library of that version. No structure changed.
 *
 * The program's id: greater than 0, not reused within the process. 0 for NULL. */
uint64_t oliviadb_program_id(const oliviadb_program *prog);
/* The programs that block the program's call that returned -3, as of now: the holders of
 * the locks it needs and the programs queued before it (as PostgreSQL's pg_blocking_pids).
 * Writes at most cap ids and returns their full number (greater than cap: ask again with
 * room); 0: nothing blocks it any more, make the call again. -1 on error
 * (oliviadb_last_error), also in client mode, where a call waits in the server. Not to be
 * called while another thread is in a call of the same program. */
int oliviadb_waiting_for(const oliviadb_program *prog, uint64_t *ids, int cap);

#ifdef __cplusplus
}
#endif

#endif
