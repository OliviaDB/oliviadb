# Archived generated clients

`0.5.5/` is the typed code (`oliviadb codegen --api 1`, TypeScript, Python and Java) of
`spec/schema/examples/bank.olv` for the whole schema and the `teller` and `kyc_agent` profiles, as
the 0.5.5 release's generator wrote it (core commit `69628512`). Nothing in it is edited. The test
`tests/archived_clients.rs` checks that this code, written by an older release, still type-checks,
compiles and loads against the current SDK runtimes (design `sdk-0.6`, 17.2: generated code of any
release runs on a later runtime). Older releases (0.1.2 to 0.5.4) are not yet archived here.
