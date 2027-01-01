# Ledger release accreditation rehearsal

This PR-only workflow exercises issue [#66](https://github.com/arthexis/gway-remote-rust/issues/66)
on a disposable, disconnected Ubuntu QEMU guest. The guest has no NIC.
It uses only synthetic catalog-free requests and retained output. There are
no enrolled endpoints, real providers or broker/listener services. The host
downloads Ubuntu bootstrap material using archive signature verification.

The workflow packages the local owner CLI twice from clean release build
directories with the pinned Rust toolchain and lockfile. It compares archive
bytes and verifies the SHA-256 and source commit again in the guest. The
archive is a synthetic x86_64 owner package, separate from the official
pilot distribution. A separately hashed Rust test binary creates the
source schema 11 data using the existing test fixture. The packaged owner
CLI runs the 11 to 14 migration.

| Boot | Required observation |
| --- | --- |
| 1 | Benign observer reads the schema 11 receipt. Mask and stop its service and timer. Persist the attempt UUID, machine and unit identities, release/package digests, ledger IDs and backup hashes. Verify the packaged migration and the preserved rows. |
| 2 | Confirm a distinct boot and the intact attempt. Verify automatic and manual starts are held by the persistent masks. Reject the wrong attempt. Append a later synthetic receipt to a second store and refuse its stale restore. Restore the untouched fixture atomically under its writer lease and retain the migrated image. |
| 3 | Confirm a second reboot. Verify both outcomes, original backup and restored digest, archived migrated image, identity, receipts and retained output. Only then unmask and start the benign observer for a local readback. Check the separate benign process is unaffected on each boot. |

The service and timer are the complete participants in this fixture. The
restore code is deliberately confined to fixed root-owned guest paths and
requires a standalone rollback-mode SQLite image. It never removes
sidecars or overwrites a store that changed after the verified migration.
A stale, mismatched, hot or incomplete attempt stops the fixture. The
host checks a success marker at each boot and fails if the guest cannot
boot or verify a phase.

The package is a same-source reproducibility fixture. This does not
attest a previously deployed binary or a real matched old package and
configuration. The ledger seed stands in for that observed source.
WAL backup, abrupt loss during publication itself, deployed-service
and external writer fencing, physical installation provenance, production
restore and rollout remain separate gates. The workflow updates neither
a real host nor a production installation path.
