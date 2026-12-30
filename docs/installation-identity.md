# Installation identity and restart recovery in Rust

This is the contract for future installations and an offline identity
verification primitive. Production integration is not enabled here.

## Identity before admission

1. Use a fresh installation transaction with admission closed. Create the
   ledger once at the protected writer path and persist its generated ID.
   Never choose an ID from an existing arbitrary file or create a new
   ledger while recovering a known installation.
2. Bind the transaction and installation ID to the node and enrollment,
   ledger ID, artifact commit and archive checksum, broker and listener
   policy digests, endpoint reservation, interface, port and SSH host-key
   fingerprint. Keep the local installation record protected and durable.
   Retain an independently authenticated, durable copy of these facts in
   the existing owner deployment evidence before opening admission.
   The deployment observer must acknowledge the exact immutable record.
   The activation can be retried against that record. A different body
   under the same transaction is a conflict.
3. For a loopback-only enrollment, provision the reviewed persistent
   address ownership and boot dependency through the owner deployment
   contract. Restore the exact address and protections at boot and refuse
   address conflicts or a missing restriction. Keep the routing, account
   and credentials of unrelated services outside the installation.
4. On each broker and listener start, stay closed until the protected
   activation record and current artifacts, host key, listener scope and
   ledger agree. Launch the listener only after verifying the network
   policy. For a runtime gate, carry the expected ledger ID into the
   actual writer session and verify it while holding the writer lease
   before admitting work. An earlier offline check cannot bind a later
   reopen by path alone.
5. When the ledger is missing, corrupt or substituted, leave Rust
   admission closed and preserve the relevant existing files and receipts.
   Recovery reconciles only the same installation and its owned network
   resources. Reopening preserves request IDs and terminal receipts.
   Dispatches with uncertain outcomes retain their original authority
   and are never replayed solely because the service restarted.

The immutable installation record binds the ledger ID and deployment
facts. A database content digest can attest a particular stopped image.
It will change as new receipts are written, so it is not a permanent
installation identifier.

## Legacy evidence

A legacy installation whose deployment evidence omitted the ledger ID
follows [the observed baseline contract](observed-legacy-baseline.md)
only if the historical identity remains unavailable. The exact approved
observation is stored separately, with an independent complete admission
census and a maintained fence. It cannot serve as the historical identity
record or authorize a fresh install. The first serving stage is
[receipt-only after a fresh startup check](observed-legacy-restart.md).
Admission requires a separate reviewed cutover.

## Verification boundaries

The existing [pilot procedure](pilot-004.md#recover-the-installed-004-listener-after-a-reboot)
and disposable QEMU test cover the dedicated listener reboot, enrolled
SSH receipt lookup, firewall reload and rollback. The quality VM test
covers substitution before network activation. The existing installer
records the ledger ID locally, while its activation receipt keeps its
legacy schema. It therefore does not provide the independent before-
admission acknowledgment required above.

The Rust offline verifier consumes an already authenticated expected ID.
It checks a bounded standalone image under exclusive maintenance custody,
validates its schema and SQLite integrity, and compares its ID in one
read-only transaction. Rust fixture tests cover a new installation,
repeat checks after reopening, a valid substituted ledger, corruption
and absence. They preserve the input bytes and do not stand in for a live
startup, an independent activation observer or an end-to-end cutover.

## Writer continuity

An intact old image with the same ledger ID can omit a later claim. An
authenticated continuity authority records the exact checkpoint from the
exclusive bounded writer session at a quiescent handoff. The next writer
compares the latest ledger ID and image digest under that same kind of
lease before returning a verified writer session. File integrity and
installation identity alone cannot authorize this transition.

Before a writer can mutate again, the external authority must durably mark
the checkpoint unusable. Publish a new clean checkpoint only under a
verified drain and authenticated authority handoff. A crash while the
checkpoint is unusable requires reconciliation and blocks admission.
Restoring the latest usable checkpoint is safe only when its freshness is
established outside the ledger. Rolling back both stores together is not
detectable by this primitive. The existing broker is not wired to this
opt-in API. The fixture restores a valid pre-claim copy with the same ID,
rejects it and verifies that the current copy retains the consumed claim.
