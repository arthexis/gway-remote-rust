# Work packages and migration

See [design status](design-status.md) for the integrated baseline, preview
limits, and pending runtime decisions.

Track in [epic #1](https://github.com/arthexis/gway-remote-rust/issues/1).

| Package | Deliverable | Exit gate |
|---|---|---|
| R0 | workspace, hosted CI, baseline inventory | reviewed source and initial contract map |
| R1 | pure typed protocol, errors, strict legacy codec | malformed IDs, field sets, profiles, bounds, round trips |
| R2 | initial enrollment / canonical authority, auth adapters | same principal/scope/issuer, revocation and peer binding |
| R3 | durable ledger, dedupe, cancellation | crash/lost ACK, unchanged polling, migrator and rollback |
| R4 | existing authenticated transport | both mixed pairings in isolated tests |
| R5 | CLI and public API compatibility | validate legacy scripts and clients |
| R6/R7 | Linux and Windows runtime | real process lifecycle, profiles, limits and cleanup |
| R8 | transfer, artifacts | bounded offsets/digests, ownership, TTL |
| R9 | federation | synthetic provider added without changing/rebuilding gateway |
| R10 | generic provider deployment | exact revision, real conflicting resources, rollback/evidence |
| R11 | Watchtower API/routing | read-only shadow against existing clients/nodes |
| R12 | core release lifecycle | reproducible package, journal and recovery |
| R13 | four-pair lab matrix / quality-node pilot | no unsafe fallback, full rollback proof |
| R14 | canary node | only after backup and idle/health check |
| R15 | Watchtower | **explicit operator approval**, same endpoint/trust, single writer |
| R16 | provider extraction | conformance evidence before deleting legacy responsibilities |
| R17 | fleet rollout | per-node authorization and health, one destination at a time |
| R18 | retire legacy | no remaining consumers, preserve receipts, compare CI and footprint |

The initial four pairings must be verified for all applicable operations:
Python gateway/Python node (baseline), Python gateway/Rust node,
Rust gateway/Python node, Rust gateway/Rust node. These are targets, not yet
proven compatibility. Existing clients and providers are independent of node
implementation. Start with read-only shadow and disposable test environments.
Only a designated quality node may receive the first physical pilot; the
normal production canary waits for verified backup completion. Offline nodes
can retain the previous implementation. Watchtower activation always requires
explicit owner approval.

Before switching a writer, reconcile live/in-doubt requests, verify state
migration (pins, identity, credentials, immutable request bindings, receipts
and artifact references), designate one writer and preserve rollback. Never run
two gateways dispatching mutations or two workers executing the same request.
Do not restore an older ledger over newly committed receipts. Provider and
legacy adapters remain until independent compatibility evidence permits
retirement.

## Offline request staging (integrated in #21)

1. Prepare a protected, stationary SQLite backup in rollback mode. Require
   exclusive control of its directory tree through both scans. Path checks,
   Unix link and mode checks and SQLite NOFOLLOW do not pin an inode across
   separate metadata, header and connection opens. Verify Windows ACLs
   externally. Keep the source and destination in separate directories.
2. Call `export_legacy_requests` with a separate private sink and explicit
   limits. Discard the entire stream on any error, including flush failure.
   Keep the resulting trusted [manifest](ledger.md) separately. Obtain
   independent evidence that the backup covered the intended requests.
3. Supply that prior manifest to `stage_legacy_requests` for a fresh path.
   An error can leave an uninitialized file. Quarantine it and retry in
   a fresh location. A successful store remains bound to its canonical path.
   A separate installation procedure must address any relocation.
4. Check active and uncertain IDs before cutover. Rollback of a failed
   staging transaction is distinct from restoring a live service. Preserving
   later receipts and checking all related stores remain future work.

Limits cover source file bytes before open, SQLite length (16,384 bytes),
records per projected table, cumulative verification bytes before each write
and whole pages of the staging database. They do not bound aggregate SQLite
memory, journal space, free disk or subsequent serving writes. Allow separate
headroom. Advisory diagnostics and periodic probes are outside this corpus.

## Publishing verification evidence (integrated in #22)

1. Independently sync the retained backup and committed unused stage before
   opening maintenance. Exclude all live SQLite users and keep both protected
   directory trees stationary. Require a local filesystem supporting atomic
   hard links without replacement. Validate ACLs externally on Windows.
2. Pass the original trusted manifest to `publish`. It writes a unique private
   temporary file, syncs its contents, links the final name once and removes
   the temporary name. Unix additionally syncs the containing directory.
   On Windows and other non-Unix platforms the caller must establish a
   separate directory durability barrier before recording publication as
   durable. The returned digest alone cannot establish that guarantee.
3. On failure or interruption quarantine residual names. A file sync failure
   precedes linking. A directory sync failure may leave a visible marker
   despite the error. Never infer success from existence or overwrite a
   prior marker. An interrupted link can also leave a second name.
4. Retain the successful digest separately. Call `verify` under exclusive
   control with that digest and the prior manifest. Recompute both images
   and match the exact marker bytes. Revalidation cannot prove a missing
   durability barrier, original completeness or safety of reverting a
   service with later receipts.

## Bounded writer restart (integrated in #23)

Keep the installation policy outside request data. Supply it again on every
bounded open. Do not fall back to record-only constructors after a failure.
Validate the local filesystem, Unix permissions or Windows ACLs and reserve
operational headroom independently. Reject WAL headers, retained WAL, SHM or
rollback journal files and inconsistent lengths. Preserve residual files for
exclusive recovery. Never discard a journal to bypass a failed open.

Before activation, rehearse draining the maximum outstanding workload after
new admission stops. Include follow-up write failures, recovery and correlated
receipt retries. Service rollback preserving later receipts remains pending.

## Reopening with pending work (integrated in #24)

Reopening reapplies the hard limit. The next new admission accounts for the
existing evidence, including uncertain claims and late result codes. Opening
an older ledger cannot create room for its outstanding work. Rehearse that
load separately before cutover and retain the original dispatch identities
when restoring capacity.

## R4 exchange coverage (integrated in #25)

Synthetic short writes, overflow, exit errors, authority changes and
reconciliation races exercise the library contract. The real SSH adapter
and both mixed Python/Rust pairings remain prerequisites for cutover.

## SSH preflight compatibility (integrated in #26)

Before activation, check installation ownership, protected ancestors,
literal host aliases, supported algorithms and path syntax. Coordinate
rotation so the plan and subsequent OpenSSH opens use the same protected
configuration. Inspect effective options locally with synthetic inputs.
Configuration expansion alone cannot test a handshake, credential use,
forced-command enforcement, timeouts or child cleanup.

## OpenSSH channel compatibility (integrated in #27)

Validate the installed binary, diagnostic format, procfs access and kernel
support for pidfd and sealed memfd. Exercise ordinary and profiled follow-ups
with both legacy pairings before cutover. The local loopback check uses synthetic
keys and an ephemeral port in a disposable copy. Hosted CI runs without SSH
connections.

## Submit interoperability (integrated in #28)

The local laboratory uses real OpenSSH and the Python protocol at
`0731157f7281f8be82d7766f3c5ebc1bc39cd50f` with a mocked executor and
synthetic keys. Ordinary, v2 and v3 requests exercise the Rust sender and
Python decoder. The reciprocal pairing awaits a Rust receiver.

## Reciprocal legacy wire compatibility (integrated in #29)

The eleven pinned Python receipts match the Rust encoder. In loopback,
the pinned Python SSH sender exercised ordinary, v2 and v3 submit, result
and cancel against the Rust receiver with a synthetic job backend.
Production forced-command configuration, worker durability, profile
admission and actual process cancellation await service integration.

## Durable receiver loopback (integrated in #30)

The pinned Python sender made 15 OpenSSH calls covering ordinary, v2 and
v3 submissions, duplicates, results and cancellation. The local synthetic
runtime counted three starts across separate receiver processes. This
exercises persistent deduplication. Process restart, signalling and retention
need a runtime with verifiable process identity.

## Linux supervisor prerequisites (integrated in #31)

Use compatible pidfd and eventfd support, trusted procfs in the current
PID namespace and exclusive responsibility for reaping the child. Before
activation, add process-group or cgroup containment, bounded private
output retention and service recovery for the existing durable claim.

## Schema 10 preview (PR #32)

The writer rejects schema 9 and preserves its contents. Moving an existing
store to schema 10 requires an explicit migration. A version marker change
alone cannot create the required schema or restore evidence. Production
migration and rollback validation remain pending.


## Node parity and next gates

| Area | Evidence and remaining work |
| --- | --- |
| R6 Linux result | Schema 11 commits private stdout and stderr with the terminal evidence and retains up to 24 KiB of raw bytes per stream (#39). The hosted #42 SSH lab checks truncation, stable raw-byte cursors, exit-code preservation and reads after broker restart. Disabling new capture still permits authorized reads of previously retained output until expiry. Existing #39 tests cover foreign-principal denial, expiry, and preservation of the exit code under the logical storage cap. The deployed pilot keeps capture off. |
| R6 Linux profiles | The #44 broker connects the profiled launcher behind a protected opt-in that defaults off. Opt-in requires private output retention, a separate broker subgroup, a protected process-free parent with delegated memory and pids controllers, and a fresh schema-13 ledger. Schema 10/11 remains readable and is not upgraded in place. Schema 13 commits observed OOM and task-limit counters with native wait evidence, independently of the unchanged legacy wire receipt. The SSH lab exercised all four v2/v3 bindings, persisted 300 s and 900 s deadlines, rejected v3 Standard under a 256 MiB parent, and checked cancellation, single-job admission and receipt recovery after restart. The actual deadline-stop regression uses a shortened receiver deadline. Before a field canary, verify full-duration expiry in isolation, the complete ancestor view, memory and task headroom, the intended swap policy and preservation of the original ledger through rollback. |
| R6 command context | The pilot shells the enrolled command under a fixed non-root account with an empty environment and no inherited capabilities. The ledger can bind cwd, env and become (#17/#19). Receiver admission for those fields requires verified process context and the existing OS privilege boundary. |
| R8 transfer and artifacts | #46 stages owner-bound sequential chunks with exact length, SHA-256 verification and a bounded lifetime. #48 charges both slots and declared bytes globally and per principal. #50 adds a private Unix spool that syncs the reservation before writing payloads, reconstructs charges after reopen and allows cleanup without transfer replay. The caller wait is bounded, and a blocked filesystem worker retains the lease and charge. Cleanup targets the generation persisted with the charge, including after reopen and request ID reuse. Before exposing a service, verify trusted ownership and stable ancestors at the spool boundary and define recovery for corrupt or orphan entries. Automated expiry cleanup, atomic publication and download remain pending. |
| R9 federation | Keep provider discovery outside Remote execution. Add a synthetic provider dynamically to the existing discovery path, prove its tools appear and disappear without rebuilding the gateway, and exercise identity rejection and bounded discovery time. |
| R10 deployment | The isolated pilot packaging and official installation path are evidence for lifecycle work. Provider-owned deployment compatibility remains a separate gate, including reversible handoff and preserved receipts. |


### Canary profile admission

The broker defaults to profiles off. The proposed canary configuration has
`enable_profiles=true`, `retain_output=true` and
`profile_policy="canary_v2_standard"`. The existing schema-13, delegated
memory/pids, headroom and separate service subgroup prerequisites still apply.
This policy admits only the exact v2 Standard binding (128 MiB and 300 s)
with the runtime's 32-task ceiling. It records a capacity/admission refusal
for a fresh v2 Extended or v3 binding. An already recorded request keeps
its original owner, wire binding and receipt across changes of policy.
A refused ID stays refused. Use a fresh ID for a newly authorized operation.

The all-profile test fixture explicitly selects `laboratory_v2_v3`. That
setting is for disposable tests, outside the physical canary procedure.
An old experimental configuration with `enable_profiles=true` but no
policy fails at startup. Legacy configurations with profiles off still
open as before and do not require the new field. Neither v2 nor v3 wire
syntax changes. No selection rule converts a v3 request into v2.

The hosted SSH tests exercise the policy change using the same schema-13
ledger. They read a previously admitted v3 receipt, reject fresh v2 Extended
and v3 bindings without creating a cgroup, and verify the v2 Standard
memory and task controls, persisted deadline and cancellation receipt. The
physical procedure still requires the persistent recovery hold, validation
of the effective systemd unit and approved post-reboot controller and
headroom checks.

Rollback preserves the schema-13 ledger separately. Revert the protected
configuration to the baseline with profiles off and no policy field, and
restore the previously verified legacy ledger and service only after the
independent persistent-hold procedure. Keep both sets of request IDs and
receipts. No previously admitted request is sent again to recover a result.
