# R3 durable request ledger

See [design status](design-status.md) for the integrated baseline, preview
limits, and pending runtime decisions.

## R3a: durable immutable binding and single dispatch claim

A request identity is not a device reservation or a second approval. The serving
boundary provides the stable authenticated owner (request ID, principal, node,
host-key fingerprint, request family) and a SHA-256 digest of the exact canonical
payload. The next implementation increment defines the binding digest for each
supported command/profile/revision and reconciles correlated receipts. This
table stores no raw command, provider arguments, secret or token. A prior
matching ID always yields the stored state and original deadline; a different
binding fails closed.

One SQLite transaction inserts the binding; another atomic transaction changes
Reserved to Dispatching before transport attempts a mutation. Concurrent
claimers cannot both win. Only the claim value returned by that committed
transition can record the dispatch outcome; it is non-cloneable and scoped
to the persisted ledger instance. Confirmed delivery is not completion.
Uncertain delivery, interrupted process, missing/malformed response, and
unverified worker readiness do not authorize another dispatch. A recovered
Dispatching row must be treated as possibly sent. An expired Reserved row
becomes ExpiredBeforeDispatch; it has not run. Proven capacity rejection
requires the compatible execution-family reason, not a generic error string.

The separate durable state types preserve the distinction between rejected
before dispatch, delivery confirmed, uncertain, and worker terminal results.
R3b will reconcile actual correlated active/terminal receipts, cancellation,
race with late acknowledgements, and restart evidence. It must never demote
an existing terminal or dispatch proof or fabricate a missing outcome. R3c
covers compatible migration/export, exclusive writer ownership, retention,
storage capacity and rollback. No request IDs are evicted or forgotten in
R3a; enforce a storage budget before production.

## Storage contract

Create a separate new database at a trusted installation-owned absolute path;
exclusive creation, dedicated application ID, schema version and random
ledger identity avoid silently initializing or overwriting a legacy database.
Open existing requires the expected application ID, schema version, actual
tables and strict request column/primary-key contract, and exactly one
valid singleton identity, all in a single read snapshot. No migration
or import of existing stores yet. Unique request IDs, strict SQLite schema,
parameterized statements, immediate write transactions, synchronous FULL
and monotonic observation timestamps. Lookup is read-only. The new database
uses SQLite's default rollback journal; choosing a different journal mode and
measuring physical writes are later deployment decisions. Matching duplicate
reservation or claim reads do not rewrite timestamps. Do not expose the
library's internal lookup directly to untrusted callers; R2 ownership remains
required at the serving boundary.

On Unix the ledger is created mode 0600 in a trusted non-writable-by-others
directory; the transport and service must use the existing protected
installation paths. Windows compilation/test does not establish ACL security;
the eventual installation verifies the private ACL. The library does not
interact with any live database or node in this phase.

## R3b.1: typed immutable execution payload and budget

The serving layer constructs an execution binding from the authenticated
owner, validated ShellCommand and an exact negotiated ProfileBinding (ordinary
has none). The digest uses the historical compact UTF-8 JSON tuple of
node, command, principal and host-key fingerprint, extended for a negotiated
profile by its version, name, seconds and, for v3, memory. v2 intentionally
omits memory. The command is hashed without normalization and not persisted.
Profile v2/v3, runtime and optional memory are durable columns so result
reconciliation after a restart can verify the exact negotiated contract.
An ordinary or deployment owner cannot carry an execution profile; a profiled
owner cannot omit it. The trusted import/digest constructor is for verified
persisted bindings, not caller-provided hashes; deployment-specific canonical
payload construction remains with the owning deployment phase.

The development schema changes from 1 to 2, with no production migration:
neither schema has been deployed. Open rejects an older/incompatible schema;
R3c will implement explicit migration procedures. Previous request-ID and
atomic claim invariants remain, including original expiration and binding
on duplicate reserve. Actual worker result reconciliation and cancellation
follow in R3b.2.

## R3b.2: reconcile correlated worker evidence

A result or cancellation response must be decoded by the node protocol and
bound to the authenticated current peer, original request ID, owner, node,
host-key, execution family and exact persisted profile. A result for a
Reserved, expired-before-dispatch, or proven rejected request contradicts the
ledger; fail without changing it. Do not accept compact gateway-unavailable
responses, arbitrary result strings, or start acknowledgements as worker
result evidence.

An active worker observation establishes delivery, even when the original
claim is still Dispatching or its outcome is Uncertain. Store the strongest
active observation (Queued, Running) and historical cancellation-requested
evidence. A cancellation request or active cancellation flag is evidence of
the request, not of terminal cancellation. Terminal state is immutable once
observed: another distinct terminal state, or an active result after terminal,
is contradictory. A cancel-only terminal status can gain terminal result
evidence and later an expired result tombstone; an out-of-order earlier result
cannot reopen an expired tombstone. None of these evidence classes promises
that node output is currently available, and raw output is not persisted here.
A delayed confirm or uncertain dispatch acknowledgement cannot demote a
stronger result; a contradictory rejection is rejected. Re-observing identical
or weaker evidence leaves the durable state and timestamp unchanged.

The unshipped development schema 3 adds worker evidence and cancellation
observation columns to schema 2. This does not install or migrate any actual
store. A pending cancellation's transport dispatch and restart/writer lifecycle
remain separate tasks; do not dispatch another command or infer non-delivery
from the absence of a reply. R3c will address historical import and recovery.

## R3c.1: exclusive serving lifecycle and read-only recovery walk

A serving writer owns a `WriterSession` for the entire dispatch lifetime, in
a private installation directory containing the ledger. The OS file lock on
a permanent empty sidecar guards one writer per installation; it is not a
permission grant, a device reservation, or an expiring lease. A stale file
after process loss has no authority and does not block reopening when the
kernel releases its lock. Never remove the lock file to recover. A second
serving writer fails before opening the ledger. The service must stop all
dispatch tasks before releasing its writer session. The low-level
transactional Ledger remains available for isolated offline tooling and
conformance tests, not a second serving path; deployment must ensure Python
and Rust do not both own the same external mutation path. A private local
filesystem with reliable advisory locking and protected parent path is a
deployment prerequisite; use the explicit Windows ACL acceptance gate.

The writer is configured with a nonzero maximum record count. Admission
of a new immutable identity checks that budget transactionally; matching
duplicates, reconciliation and existing claims remain possible at capacity.
No tombstone is dropped to make room. The record count alone cannot
establish available disk space. Bounded sessions also apply the byte
policy described below.

Before accepting traffic, the writer can enumerate nonterminal rows in
stable request-ID order using bounded pages (maximum 256). Each page is
read-only and internally consistent; the startup walk must be serialized
with mutations. Unclaimed rows are distinguished from unclaimed expired
rows, possibly sent rows (Dispatching/Uncertain), and proven delivery
(Dispatched). No mutation, rerun, inferred worker failure, reissued claim,
or expiry transition occurs during inspection. Only an authenticated matching
submission with its exact payload can claim an unexpired Reserved row.
Claimed rows may only be followed up using correlated worker evidence.
The normal claim path persists pre-dispatch expiry if needed. The list
does not include already terminal/rejected rows. No legacy migration,
physical free-space policy or transport has been activated by this increment.

Review correction: the unshipped schema advances to 4. The singleton
`ledger_identity.writer_path` binds a serving store to its private canonical
installation path; isolated low-level ledgers have NULL. The low-level open
cannot open a serving store and the serving open cannot adopt an unbound
store. Reject aliased/relocated paths (Unix also rejects multiply linked
database files) and require the existing empty lock file on reopen rather
than silently creating another writer lock. A nonempty lock is invalid and
must never be truncated. Windows installation still verifies private ACLs;
the persisted path binding also prevents a distinct directory lock from
claiming the same database through a Windows hardlink. Import and relocation
need a deliberate offline procedure; no such migration is implemented.

Recovery excludes only recognized terminal/rejected states, so a malformed
unrecognized state surfaces as an invalid record. Separate first-page and
cursor queries permit a request-ID index seek. No new data was deployed
or migrated by changing this preview schema.

## R3c.2a: pure legacy record projection

No live or historical store is opened by this increment. The offline PR #21
adapter reads the Python request family into borrowed
`LegacyRequestRow` values, checks related rows for orphans and stages a new store. No grant is created by reading a
historical owner. The converter validates the canonical ID, principal, node
and host-key digest. Recompute the old execution digest with the exact
stored command, or the old deployment digest with its exact canonical
application/revision binding. Reject a mismatch. Preserve the exact validated command in the private payload only.
Exclude it from the verification stream and diagnostics.

The legacy requests table has no kind column. A nonprofiled string beginning
with `deployment:` may be a shell command or a deployment; do not infer its
kind from syntax. Require independently correlated historical evidence to
disambiguate it. A profiled row has an execution type; verify the exact
name/runtime/memory combination. At a consistent migration snapshot
`dispatch_allowed` must be zero. It is not carried as an authorization.

Timestamps at the serving boundary will use signed UTC epoch microseconds
to preserve Python's timezone-aware ISO timestamp precision. The converter
accepts RFC 3339 with an offset and exact microsecond representability,
rejecting ambiguous/precision-losing formats and invalid time relationships.
The same binding and original deadline must remain after import.

The legacy state is preserved, including Dispatching and Uncertain. A
legacy failed state is a proven pre-dispatch rejection/expiry only when
the matching typed associated receipt exists. Conflicting evidence fails
conversion. A historical terminal state is preserved without fabricating
a current authenticated worker receipt or cancellation request: schema 5
adds `historical_terminal`, ranked below newly verified terminal_status,
terminal_result and terminal_expired. Worker output and credentials are outside this import. The unshipped Rust schema 4 is not silently upgraded.

## Offline verification and staging (integrated in #21)

The canonical export emits one compact UTF-8 JSON array per request in
binary ID order with a final LF per array. Fields in order are
`gway-requests-v1`, ID, kind, binding digest, profile ID or null, creation,
deadline and update in UTC microseconds, projected state and evidence.
Retain count, exact byte length and SHA-256 over the complete stream.
A normalized export cannot recover private commands. Matching the manifest
attests to agreement between projections. It cannot establish upstream
completeness, backup provenance or the physical outcome of a command.

A second scan joins profiles, rejections and expiries. Mismatched counts,
ambiguous deployment prefixes or a nonzero dispatch flag fail the scan.
The destination transaction includes schema, path identity, bindings,
private payloads and initial events. Verify each readback and the manifest
before commit. Dispatching and uncertain requests retain their original
claim status. Reopening cannot claim either again.

## Relational ledger revision (schema 6, unshipped)

See [data-model.md](data-model.md) for the current model and [schema.sql](../crates/remote-ledger/src/schema.sql)
for the exact DDL. This revision supersedes the earlier mutable-row storage:
immutable `requests`, typed reference tables and profile definitions, FK
constraints, append-only `request_events`, and nonmaterialized views
`request_current` and `request_history`. Normal state changes insert only
one event, duplicates do not append; no status table is updated. Existing
Rust APIs and claim/receipt guarantees remain. Startup checks exact schema,
reference data, FKs and initial/contiguous events; no automatic upgrade from
the previous unshipped schema.

Operator review also requested private exact command persistence as well as
the digest. That will be implemented next, not in schema 6. The earlier
digest-only descriptions are historical, and the future payload must remain
outside public projections, logs, CI and default responses.

## Private payload and typed elevation (schema 7, unshipped)

The operator requested exact command text with SHA-256 for private audit,
and Ansible-style `node_exec.become` (boolean, false by default). Schema
7 stores the immutable complete reviewed payload in a separate FK table,
requires it before a new reservation, preserves it on duplicate requests,
and verifies the binding again before a claim / explicit owner-checked
lookup. Ordinary lookup and SQL views exclude raw payload. The legacy
projection now retains validated private text in its trusted input carrier
for the later migration, not in logs or public output. Legacy timestamps
and prior v2/v3 semantics remain.

`become_requested` is an immutable requested privilege, not another
approval. No typed true intent can dispatch until the new peer capability and
runtime evidence exist; the existing Python decoder is explicitly
incompatible with true. No auth or sudoers changes. See data-model.md for
canonical digest and compatibility details.

## Legacy exit code (schema 8 integrated, PR #18)

`legacy_exit_code` records an actual signed 32-bit code from a
correlated terminal legacy result. Current and historical views expose it
as optional evidence. Terminal status, expiry, cancellation, lost delivery,
and historical import do not synthesize a code. An absent code can be filled
by a later same-state terminal result, including after output expires. Old
observations cannot clear it, conflicts fail, and identical observations do
not write. Event append groups status, evidence, cancel flag, code and origin
in one typed observation. The platform-native outcome, verified process
identity, and reasons such as deadline, cancellation and OOM are R6/R7 work.

In schema 8, `become_requested=true` can only be `reserved` or
`expired_before_dispatch`. SQL appends, startup validation and current
lookup enforce this invariant. A reservation can expire at its deadline
without a claim or worker code. R4/R6 peer and runtime evidence is required
before the ledger can record an elevated dispatch.

## Private execution context (schema 9 integrated, PR #19)

`cwd` is an optional absolute working directory. `envs` is an optional
map of portable names and exact UTF-8 values. The decoder rejects invalid
types, duplicate keys, case collisions, NUL and oversized data. It preserves
path and value bytes. Path style is typed as `Posix` or `WindowsDrive`.
POSIX rejects backslashes, including mixed UNC/device spellings. Absolute
Windows drive paths retain either internal separator. The future runtime must
match its OS to the path style and verify the actual directory and environment
before launch. `pwd` is not an input field.

Schema 9 adds `context_requested` to the binding and views and a private
`context_json` column alongside the payload. Nonempty context is canonical
JSON with a versioned digest suffix. Missing context and an empty environment
alone have the same legacy digest. The private read rechecks the authenticated
owner and the digest. Legacy request/receipt/claim paths do not support the
typed context. SQL append, startup and current lookup restrict contextual
requests to reserved or expired before dispatch. R4/R6 remain pending.

## Cold comparison (integrated in #22)

Reopen both committed images read-only. Check standalone rollback headers,
file/page lengths and SQLite integrity. Validate the stage schema, foreign
keys, installation path and record count. Require exactly the first import
event for each request, including requests still uncertain. Reject even a
later evidence update that preserves a terminal state. Match each normalized
snapshot and verify private payload digests before comparing the complete
projection with the independently retained manifest.

The combined ceiling subtracts the two main file lengths using checked
arithmetic and bounds the serialized marker by the remainder. Include free
pages and the final LF. The JSONL byte limit remains separate. WAL, SHM
and rollback journal sidecars disqualify either image. Provision separate
capacity for filesystem allocation, metadata, interrupted attempts, journals
and serving traffic.

## Active writer byte policy (integrated in #23)

`create_bounded` and `open_bounded` enforce SQLite DELETE journaling and
reapply the main database page limit for the connection. Divide admission
and hard byte limits by the actual SQLite page size, rounding down. The
admission ceiling must allow at least one page and be strictly below the
effective hard page ceiling. File lengths include unused pages. Neither
limit covers filesystem allocation or the rollback journal.

Within the immediate reservation transaction, resolve existing IDs before
checking admission. Matching retries return the original deadline and
observation. Mismatched bindings still fail. For new IDs, check the count,
file length and available volume space. Require at least
`database_bytes - current_length + spare_bytes` with checked arithmetic.
Recheck the page footprint after all inserts. An admission failure rolls
back the new identity. SQLite can reach the hard limit before the final
check and return a storage error.

### Sizing follow-up space in #23

One extra page is a minimum configuration check. A tree split can require
multiple pages. In a synthetic Linux run with 4096-byte pages, 72 KiB for
admission and 76 KiB hard, 37 requests fit. The eleventh sequential result
failed with Storage while the main file was still 72 KiB. The claim remained
Dispatching across restart. A maintenance increase allowed the same result
to reconcile without another dispatch. With a 256 KiB ceiling, the synthetic
interleaved workload completed after admission closed. These measurements
are fixture-specific. Size for concurrent active requests, cancellation,
late evidence and index growth before enabling a service.

When storage is exhausted, retain the last confirmed state, restore capacity
under controlled maintenance and reconcile without replaying a claimed
operation. Free space is sampled at creation and new admission. Other writers
on the same volume can consume it before commit.

### Accounting for pending events (integrated in #24)

After the provisional inserts, subtract the current page count from the
hard ceiling. Allow two pages for tree splits and count the remaining bytes
at 384 per event for pages of at least 1 KiB, otherwise 1024 per event.
These estimates assume the schema 9 UTF-8 layout. If nine events per ID fit,
skip the scan. Otherwise sum the remaining transitions in `request_current`
and roll back the new identity if the estimate exceeds the available slots.

The longest tested path adds claim, uncertainty, queued, running, a cancel
request, terminal status, terminal result, expiry and a delayed exit code.
The last event enriches the expired observation without reopening the job.
Duplicate receipts consume no rows. With the same 64 KiB initial image and
72/76 KiB limits as above, the first ordinary reservation fits and the second
is refused. The first result persists after reopening. Tests also interleave
claims and cancellation with 512 through 8192 byte pages and mixed payloads.

Fragmentation, deeper splits, journal space and concurrent volume use can
still cause failures. The allowance is an admission estimate. Never infer
a terminal outcome or permission to resend from a storage error.

## In-flight legacy follow-ups (integrated in #25)

Capture the ledger identity, binding and original timestamps. On return,
recheck them against the writer and reconcile against its latest state.
A response from a different store or contradicted by proven rejection
cannot be released. Pending cancellation is distinct from a terminal result.
A late acknowledgement cannot reopen a completed job. Consumers must use
the returned snapshot for current state even when the wire reply is older.

An ambiguous exchange leaves the previous durable observation intact. A
lost response cannot authorize another claim. After restart, reconcile the
original identity through the current authenticated route.

## Locally interrupted SSH exchanges (integrated in #27)

A cancellation signal interrupts local waits and the adapter kills and reaps
its child on abort. A failed write, missing or malformed receipt, or nonzero
exit after transmission begins returns uncertainty. The claim remains consumed.
Record state changes only after a clean, correlated exchange and reconciliation.

## Durable claim before legacy submit (integrated in #28)

The one-shot claim must commit before the first write. Authentication failure
and frame construction failure leave a reserved row unclaimed. A dropped
claim leaves Dispatching. Correlated acceptance confirms dispatch. Only
documented capacity or admission rejections are conclusive. Ambiguous
submission stays uncertain. Reopening the ledger preserves the consumed
claim, even when storing the observation failed. Reconcile by original ID.

## Node-side job contract (integrated in #29)

Before side effects the backend must bind the request ID to the original
command and profile atomically. Return prior evidence for duplicates, reject
changed bindings and correlate result and cancel with the same stored
identity. Cancellation intent and terminal cancellation remain distinct.
The receiver tests substitute a backend and establish only the wire contract.

## Durable managed-node receiver

The node uses its own protected installation ledger and the existing
schema and writer lease. The trusted forced-command integration supplies a
stable local principal namespace and the enrolled endpoint. The request
contributes its execution ID, command and profile.

For a new submit, commit the immutable binding, private payload,
reservation and dispatch claim in one SQLite transaction before invoking
the local runtime. An exact duplicate returns the retained start evidence
when available. A changed binding is refused. A crash after claim or an
ambiguous runtime acknowledgement preserves the consumed claim across
restart. The receiver reports an error when start evidence is uncertain.
The gateway can reconcile by ID without resending the command.

Result and cancel check the original endpoint, ID, profile and local
principal before inspecting the local runtime. Correlated observations
use the existing append-only reconciliation logic. A cancellation
acknowledgement leaves the execution active until terminal evidence is
available. The runtime still owns process identity, idempotent signalling,
output retention and recovery of real processes. Synthetic tests exercise
the receiver library and durable store.

### Expired reply after late evidence

The committed terminal expiry governs the receipt. A late terminal result
may preserve newly learned exit code evidence while the response stays expired.
The expired wire form carries empty output and a null exit code. Reopening
the ledger preserves both expiry and the internal code. A duplicate submit
returns the prior acceptance without another start. The receiver regression
exercises ordinary, runtime-only v2 and runtime-and-memory v3 requests.

## Direct child evidence (integrated in #31)

A future runtime can persist the observed exit code or signal separately
from the local stop request. Reattachment observes a live task. Durable
claim binding, persistence of process evidence, recovery of exit status
after restart and descendant cleanup require runtime integration.

## Linux process evidence in schema 10

The node writer can consume a durable execution claim to launch an
authorized direct child. It records a verified Linux identity alongside the
dispatch event in the same transaction. A later commit pairs the observed
wait status and optional stop request with the terminal event. The legacy
receipt exposes the exit code only when the kernel reported one. The
private evidence retains the signal and cancellation or deadline request.
The receipt has no retained process output in this increment.

Recovery under the writer lease first checks for a committed outcome. For a
live process it acquires a fresh pidfd and verifies the stored identity.
Loss of wait evidence leaves `Uncertain` and the claim consumed. If the
writer loses storage capacity after launch, the local supervisor cleans up
the direct child and the durable claim still prevents another launch.
A reopened live handle can observe the process but cannot reap the old
parent's child or supply its exit status.

The schema advances from the unshipped schema 9. Existing schema 9 files
require explicit migration before reopening. The Linux adapter is intended
for controlled direct children. Forced-command wiring, descendant
containment and output retention remain future integration work.

### Open review findings in PR #32

The Linux evidence insert trigger accepts REPLACE against existing rows
when recursive triggers are off. A synthetic store with foreign keys on
accepted replacement of identity_json by an invalid record while keeping
the event link. Guard the primary key and the identity/exit uniqueness
constraints before any replacement can remove a row.

Native recovery can return an available terminal receipt with a prior exit
code after the ledger reaches TerminalExpired. Derive receipt availability
from committed worker evidence and preserve the internal native wait facts.
The current empty output does not change the expiry contract.

The process evidence rejects conflicts on both its event key and its
one-identity and one-exit indexes before SQLite applies conflict handling.
A later correlated wait observation may retain the actual code after
result expiry. Recovery still emits the expired receipt, with the code
kept only as internal evidence.
