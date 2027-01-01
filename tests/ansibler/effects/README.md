# PR3 · synthetic Remote Rust effect descriptors

These schema 1 descriptors model two store operations for A5. Their
`fixture.gway.*` names have no executable modules. The version and descriptor
byte digests are synthetic pins supplied by the controller fixture in
`test_effects.py`. They are unrelated to approval of an installed collection.
`references.json` selects those contracts using exact pins. Changing a
reference cannot replace the controller's expected descriptors or ordering.

The direct tasks carry exactly `operation` and a declared logical
`resource`. At each phase the controller checks the ordered bindings.
The cut must observe the ledger, declare its transition, then observe the
catalog and declare registration. Each write requires its own earlier cut
observation and has before/after observations with the same module pin and
store. Fence, quiescence and backup are obligations. Independent readback
and recovery remain outstanding. No receipt, manifest content, artifact
identity or data-plane state follows from successful analysis.

## Real adapter boundary

The descriptor format describes phase, resource effects and dependencies.
It does not express the owner's arguments or resolve protected evidence.
A future generic adapter must bind the reviewed collection and module
contract to exact release and descriptor digests, and resolve scoped typed
references from independent controller and attempt evidence. It must
preserve static diagnostics and separately prove the runtime gates.
The consumer must not be allowed to supply executable names, arbitrary
commands, adapter code or predicates that override result classification.

For registration the Remote consumer must declare a catalog store,
provider ID, intent, expected generation, approved owner adapter and
release, and a protected manifest reference for registration. Runtime
must check the live fence and CAS, verified artifact at the protected
alias, and read back the resulting generation and digest with independent
artifact evidence. The synthetic descriptor models registration, with no
withdrawal operation or adapter exposed here.

For transition the consumer must declare the explicit store and reviewed
11 → 14 pair, approved owner adapter and release, and attempt-bound
references to an independent backup digest and ledger ID. Runtime must
verify the writers and timers are fenced and quiesced, source, backup and
target shapes match, and a compatible restore was rehearsed. It must keep
source and backup on uncertainty and reconcile with the owning writer
before any further mutation. A successful process exit alone cannot
authorize an observation or reconciliation.

Ansibler #26 cannot describe the real A5 implicit migration. It rejects
implicit migration ordering with `LIFE004` and accepts only literal direct
tasks. The actual A5 tree and its exact PHASE002/003 assertions are
unchanged. A generic reviewed typed-argument and explicit migration
adapter is a separate dependency. The approved real artifact, rollback
evidence and authorization in #66 remain pending.

The PR-only static job pins Ansibler at `a007e9e77606c93a2cde8971df4b53dc13efe0e4` and runs the analyzer
without networking. This fixture uses a separate installation from the
existing A5 runtime rehearsal. Its tests reject wrong destination, wrong
order, changed digest, stale versions, injected arguments and dynamic
context without invoking any task.
