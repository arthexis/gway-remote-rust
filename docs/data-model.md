# GWay Remote Rust: database model

See [design status](design-status.md) for the integrated baseline, preview
limits, and pending runtime decisions.

Status: schema 9 integrated in #19 and unshipped. PR #21 integrated offline staging. PR #22 added external verification evidence.
This file will be updated in the same PR as each physical schema change. The
DDL in the ledger crate, its schema version, and conformance tests are
authoritative. Proposed entities are marked as such.

## Decisions

- Keep a normalized, append-only request/observation ledger rather than
  mutating a request row every time its state changes.
- Store stable reference codes and versioned parameter definitions in tables,
  with foreign keys enabled on every connection. A different protocol/budget
  definition gets a new key, never a retroactive change to a referenced row.
- One canonical current-state nonmaterialized view over immutable request
  metadata and the latest effective events. No second status table, cache or
  approval system. Duplicate polls leave zero rows and journal bytes changed.
- Retain the exact authorized shell command (or canonical deployment payload)
  in a private one-to-one payload record in addition to the SHA-256 binding.
  Keep payload out of public views, receipt/debug/error output, ordinary logs,
  telemetry, CI, and public export. Access requires the same authenticated
  owner/route check as follow-ups, not a second grant. Never persist OAuth
  headers, credentials from the authorization exchange, stdout or stderr as
  part of the command. Explicit command text may itself contain sensitive data:
  use private owner-only storage, bounded retention policy to be designed,
  skip plaintext in public diagnostics, and prefer secret references when
  authoring commands.
- No FK across live external identity catalogs or provider databases. Verify
  actual current owner and attested endpoint using the existing trusted
  authority and transport. FKs within this owned database strengthen
  consistency without introducing copied permissions.

## Diagnostic telemetry (proposal #69)

Trace retention is separate from this durable ledger. A diagnostic store may
retain `trace_id`, span and parent identifiers, opaque request correlation,
observed operation/status/duration and redacted error origin until expiry.
The identifier is a logical correlation only; no cross-store FK, receipt,
permission or durable state is derived from telemetry. Backend selection
(Jaeger/Badger vs independent SQLite) is pending isolated measurements;
see [observability](observability.md). No physical ledger schema change is
proposed for this design.

## Physical model (schema 9 integrated)

- `ledger_identity(singleton PK, id, writer_path)`: one per file. Serving
  path immutable. Explicit offline migration/rebind only; no second
  administrator grant.
- `request_kinds(code PK)`: ordinary, profiled, deployment. Stable protocol
  identifiers, not configurable per-operation permissions.
- `request_states(code PK)`: known durable state codes. State graph remains
  typed Rust. Semantics are not editable by operators at runtime.
- `worker_evidence_kinds(code PK, rank UNIQUE)`: none, queued, running,
  historical_terminal, terminal_status, terminal_result, terminal_expired.
  Version/compatibility rules prevent changed historic meaning.
- `event_origins(code PK)`: reservation, dispatch, worker, legacy_import.
- `profile_definitions(profile_id PK, profile, wire_version,
  runtime_seconds, wire_memory_bytes, effective_memory_bytes)`: immutable
  profile definitions keyed to exact negotiated values. v2 has NULL wire
  memory and retains effective legacy 128 MiB; v3 standard 512 MiB and
  extended 1 GiB. A UNIQUE exact contract
  and Rust validation prevent numeric drift and unknown profiles.
- `requests(request_id PK, principal, node, host_key, kind FK,
  payload_digest, created_at, expires_at, profile_id FK nullable, become_requested, context_requested)`: immutable
  owner/binding. Exactly profiled requests have a profile reference. Null is
  deliberate for ordinary/deployment, rather than an invented default.
- `request_events(request_id FK, event_no, state FK, worker_evidence FK,
  cancel_requested, observed_at, origin FK, legacy_exit_code,
  PRIMARY KEY(request_id,event_no))`:
  append a complete state/evidence observation only when it changes. First
  event is reservation or explicit imported snapshot: historical source
  provenance recorded, no fabricated history. Event numbers are local to
  request. Ordering by event_no rather than clock handles skew. Record the
  observation instant in UTC microseconds, nondecreasing from prior state.
  Rust uses one BEGIN IMMEDIATE transaction to validate current state and insert
  next event; only the winner of Reserved -> Dispatching can send. Duplicate,
  stale, or conflicting evidence cannot grow the log. Terminal is immutable
  except for monotonic evidence upgrades.
- `request_current`: ordinary SQL view, exposing binding and latest state,
  timestamps, profile definition and evidence. Does not include payload.
  Latest row by indexed `(request_id,event_no)`; no materialized view or
  separate current-state update. Enforce append-only at SQL boundary with
  constraints/triggers and WITHOUT ROWID tables, and strict startup schema validation. Missing initial
  event, malformed constants, corrupt relationship, unexpected schema or
  skipped event sequence fail closed rather than appear as absence.
- `request_history` is a second ordinary SQL view over all events and
  their owner binding, omitting command by default. A dedicated authorized lookup can show
  exact payload when requested.


## Implemented private payload (schema 7; not deployed)

- `request_payloads(request_id PK/FK, payload TEXT)`: exact full verified
  payload. The core must not create a serving request without an appropriate
  payload. Migration imports only validated private historical text; no
  reconstitution of absent text. Defer if unavailable. Explicit private diagnostic lookup checks authenticated current owner, node,
  key and family; verifies exact command digest. Never select this table in
  routine state views, logs, or automatic exports.

## Data lifetime and security

Working DB starts private and local to each serving installation. The live
schema is versioned and secret-bearing command records are not public
artifacts. Source archives and staging migration evidence remain protected.
Keep request IDs and digests for replay prevention even if a later approved
retention policy makes old full payloads unavailable. Append-only applies to
normal lifecycle writes; any future compaction/archive/retention procedure
must be explicit, preserve durable receipt/identity evidence, and be tested.
Do not silently drop data to fit capacity. Report full, reject new IDs while
allowing necessary reconciliation. No new external authorization.

## Next engineering increments

1. Completed R3c.2a pure legacy projection, including timestamp precision
   validation (no store mutation).
2. Implemented in this increment normalized reference tables, immutable requests, append-only
   request events and current view; use FK checks and exact schema contract.
   Regression: ID collision, orphan event, duplicate polls no writes,
   concurrent claims, corrupt state, terminal and cancellation evidence,
   profile reference stability, view reads and index plan.
3. Completed in schema 7: exact private command or canonical deployment
   payload, owner-checked point lookup, and digest verification before claim.
   Private export and retention policies remain pending.
4. PR #21 integrated read-only joins and transactional staging. Each request
   supplies one immutable binding, its exact private command with NULL
   context and a single initial `legacy_import` event. Preserve UTC
   microseconds and the original deadline. An imported terminal state has
   `historical_terminal` evidence, NULL exit code and no cancellation flag.
   A failed request needs correlated rejection or expiry evidence before
   it can be classified as rejected or expired before dispatch.
   Reconciliation and rollback preserving newer receipts remain pending.
5. Keep this document and generated schema/diagram current; issue revised PDF
   after the implementation and CI are complete, with exact merged revision.

## Future node runtime identity (R6/R7; operator question 18:43 CST)

The gateway request ID is the durable correlation key, not a process ID. The
node owns a local worker execution record and immutable lifecycle events. On
Linux record request ID, observed PID + boot ID + start-time ticks (and PID
namespace identity when relevant); hold pidfd in memory while available, or
persist a uniquely named systemd unit and invocation ID/cgroup when managed by
systemd. Poll/cancel only after matching the same OS process identity. Windows
holds a process handle / Job Object while live and records PID + exact creation
time and boot/session identity for revalidation; handle values are never
persisted as reusable authority. After restart, distinguish verified active,
verified terminal, and uncertain/missing receipt; absence is not proof of
nonexecution and never permits duplicate dispatch. Watchtower stores correlated
worker evidence, not a remotely actionable bare PID. Actual platform-specific
API verification and retention belong to R6/R7.

## Schema integrity and performance

DDL authority: [schema.sql](../crates/remote-ledger/src/schema.sql). The
reference seed values are immutable for the schema version; a deliberate
future schema migration adds new definitions without overwriting historic
ones. On open, compare the SQLite object contract and all reference rows
against a disposable in-memory instance of the same DDL. Enable foreign
keys on every connection; check references, initial events and contiguous
sequence once at opening. Regular reads do not repeat that full scan. The
two views are nonmaterialized. Append triggers prohibit update/delete,
conflicting replacement and out-of-order/contradictory observation shape.
The typed Rust graph remains the source of transition/correlation law;
triggers provide only storage invariants. No extra application-level
authorization. Raw SQL is not an interface to execute commands.

Schema 5 (unshipped) remains incompatible and is refused on open. Schema 6
has no in-place upgrader; the later offline migrator creates a fresh staged
store. Exact command storage is now implemented in schema 7; offline staging is integrated.
R6/R7 runtime entities remain pending. Update this file with each subsequent physical
model change.

## Legacy exit evidence (schema 8 integrated) and planned runtime journal

Schema 8 adds nullable `legacy_exit_code` to the append-only observation
and to both views. The Rust API introduces a signed 32-bit value only from
a correlated terminal result. A later status, cancel acknowledgement or
expiry preserves an observed code. The same terminal state may acquire
a previously missing code from a correlated delayed result, even after
expiry. Contradictory codes fail; identical evidence appends no event.
An imported terminal state, timeout without code, or bare terminal status
preserves absence. Zero is an observation and never a default.
SQL enforces the storage shape and startup checks stored code evidence.

Platform-native outcome is separate planned work: keep observed Linux exit
vs signal, Windows unsigned exit, and deadline, cancellation or OOM reason
distinct. Verified node process identity and an event-driven lifecycle
belong to R6/R7.

Distinguish durable lifecycle evidence from application logging:

- Lifecycle ledger: essential claims, actual state changes, terminal status,
  exit evidence, and correlated receipts are durable. Loss of these after
  restart would make ambiguous mutation replay unsafe.
- Diagnostic journal: normal/debug/information messages use a bounded
  in-memory ring by default. Read-only diagnostics may show the recent
  buffer when authorized; restart loses routine messages by design.
- Persistent errors: bounded, structured error records only (timestamp,
  request ID when applicable, component/phase, typed error code, severity,
  sanitized actionable diagnostic). Coalesce repeated identical errors and
  rate-limit sustained faults; retain real transitions and first/last
  observations without rewriting counters on every occurrence. Define
  retention and byte budgets; no unbounded app log growth, full command,
  authorization token, private output, routine health probes or no-op polls.
- Keep node diagnostics local; forward correlated error evidence to
  Watchtower only as needed rather than duplicate every log. Linux
  integration may use a service-local volatile journald namespace or a
  memory ring, with deliberate separate persistent error routing. Do not
  alter global journald policy or turn ordinary stdout into disk writes.
  Windows equivalent uses an in-process ring and controlled durable error
  sink. Verify restarts, unexpected process loss, journal retention and
  measured bytes written on the lab node before production.
  
Platform-native outcomes and the OS-specific error journal remain follow-up
work. Schema 8 introduced legacy evidence, with no in-place
upgrade of the previous development schemas.

Schema review correction: all physical tables are STRICT, WITHOUT ROWID to prevent replacement through hidden physical row identifiers. On open, verify initial event origin/state, chronology, contiguous sequence, nondecreasing evidence and cancellation, and no terminal state change or identical duplicate event. Corrupt restored data must fail closed even when the exact schema objects are present.

## Optional `node_exec.become` (schema 7; operator request 18:57 CST)

The public request accepts a strictly boolean optional `become`, default
false. The Rust getter is `become_requested()` (become is a reserved Rust
keyword). Preserve historical false/default digest compatibility. True
appends the typed, versioned JSON element `["gway-elevation-v1",true]`
to the exact legacy binding tuple before SHA-256; the same command and
same ID with a changed elevation flag is a binding mismatch.
The request row stores immutable `become_requested`. Historical commands
containing literal sudo remain exact old commands; false means no explicit
typed elevation request, not that the script cannot have side effects.

No new user authorization, scope, sudoer exception, or credential.
For an already enrolled managed node the authenticated current execution
account must have the existing OS elevation capability. Linux runtime
will invoke sudo noninteractively via structured process arguments (or
existing supported equivalent), with root as normal target, never build
a shell-prefixed command or send a password. Restricted relays and
provider-only nodes do not gain generic elevated execution. Windows
requires legitimate existing equivalent; unsupported or denied elevation
fails without running at a different privilege. Record effective identity
and typed failure/exit outcome only after actual evidence.

The existing Python wire has no typed flag/effective-enrollment evidence.
The legacy codec explicitly rejects true; no fallback or reinterpretation
as literal sudo. This increment decodes, validates and durably binds intent
but intentionally refuses an elevated dispatch claim until R4/R6 implement
negotiated wire/effective execution evidence. Continue serving false/default
via the legacy-compatible digest. The new payload table is STRICT WITHOUT ROWID,
immutable, bounded (4 KiB UTF-8), FK-linked one-to-one and required at reservation
and reopen. Raw text appears neither in binding equality nor Debug/receipts/
views. A digest-only binding cannot reserve a new ID. Before a claim or
explicit private diagnostic lookup, recompute the exact payload hash.

### Elevation intent invariant (schema 8)

The only valid states for `become_requested=true` are `reserved` and
`expired_before_dispatch`. SQL appends, opening validation and live lookup
reject any other state. Expiry before claim records no exit code. A future
contract must verify effective elevation before accepting worker evidence.

## Execution context (schema 9 integrated)

`requests.context_requested` is an immutable boolean and the only
context-related field in the two views. `request_payloads.context_json`
contains private canonical JSON for a nonempty context; empty context is NULL.
The one-to-one payload relationship checks marker presence on insertion and
at startup. Explicit private reads validate syntax, canonical bytes and
binding digest, including revalidating the stored working-directory style.
Canonical JSON stores the exact path spelling; its inferred style is derived
on read and adds no digest field. A private lookup does not authorize launch. The current schema restricts
contextual histories to reservation or expiry before dispatch. Schema 9 has no in-place upgrade from schema 8.

## Native budget persistence (future)

PR #20 introduces no storage change. Preserve the exact legacy wire binding
and digest. For native negotiation, bind the policy version, selected profile,
effective seconds, MiB and weighted slots immutably before dispatch. Record the
actual selected legacy contract when translating. Keep the requested minima
distinct from that allocation. Auto is a selector. Validate bounded values
against versioned policy rules instead of seeding every possible pair.
Verify correlated receipts and recover the same choice after restart.

## External verification marker (integrated in #22)

The private file `.remote-ledger-legacy-v1` is a compact JSON array with
one trailing LF. In order it carries the tag `gway-legacy-stage-v1`, schema
version, ledger ID, prior manifest record count, export length and SHA-256,
then the original backup length and SHA-256, then the stage length and SHA-256.
The two image hashes include every byte, including unused pages. Changes to
backup metadata can invalidate the marker even with identical request JSONL.
Keep its SHA-256 independently. This artifact adds no schema rows or worker
receipts and cannot recover the private payload on its own.

## Active writer limits (integrated in #23)

Schema 9 keeps no per-request quota or durable policy row. The main file
length includes free SQLite pages. Compare it to page count times page size
on bounded reopen and before new admission. Check logical pages again inside
the transaction after inserting the request, private payload and first event.
A rollback removes the entire attempted insertion, including overflow pages.
The hard page limit also applies to later evidence. Preserve the last durable
observation on write failure and reconcile against the same request identity.

## Event growth estimate (integrated in #24)

Derive the allowance from the current view and evidence ranks. A reserved
ordinary request may still append nine events. A deferred context or become
request can currently only expire. A proven rejection or pre-dispatch expiry
has no further events. Even terminal expiry can leave one missing exit code.
No schema or quota rows change. Review this estimate whenever the state
graph, event encoding, page layout or indexes change.

## Follow-up correlation (integrated in #25)

The transport reads existing public metadata. No command, output buffer or
transport attempt becomes a new schema 9 row. Only a changed observation
accepted by the ledger appends an event. The store ID survives writer
restart and distinguishes independent stores with matching request IDs.

## Local SSH preparation (integrated in #26)

The route and pin supply ephemeral connection parameters. Schema 9 stores
neither the argument vector nor SSH material. A local fingerprint match
cannot establish delivery, change an event or acquire another claim.

## Initial submission evidence (integrated in #28)

The initial transport uses the existing private payload and append-only
events in schema 9. It adds no schema objects. The first event after reserve
records the durable claim. A later observation may add confirmation,
documented rejection or uncertainty. Dispatch confirmation proves acceptance
of the request. Terminal evidence comes from reconciliation.

## Correlated outbound observations (integrated in #29)

The receiver derives node, request ID and profile from the decoded request.
It validates the encoded observation using the gateway reply decoder before
writing any bytes. Backend errors and incompatible observations yield no
receipt. The receiver introduces no durable storage schema.

## Node-side durable state (integrated in #30)

The existing schema stores immutable identity, command and events.
Reservation and claim commit atomically before the local start. A fault
before commit can leave no identity. If acknowledgement persistence fails
after invocation, the consumed claim survives and protects against replay.
The process outcome must be recovered through the runtime.

## Local process identity (integrated in #31)

The serializable record contains request ID, PID, boot ID, start ticks,
and PID namespace device and inode. Node-owned storage must bind it to
the original request. A fresh pidfd can observe a matching live task.
A missing or mismatched task leaves the outcome unresolved. The record
holds no wait status, output or authorization and is not in schema 9.

## Private Linux evidence (schema 10 preview, PR #32)

The new table links identity and wait evidence to the corresponding event
by composite foreign key. The public views keep the existing projection.
The private record separates kernel exit code or signal from the local stop
request. The insert trigger protects the composite event key and both partial
unique indexes from conflict handling. Expired recovery may retain private
wait evidence while returning an expired receipt.
