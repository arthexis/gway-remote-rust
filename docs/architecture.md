# ADR 0001: independent typed control plane

See [design status](design-status.md) for the integrated baseline, preview
limits, and pending runtime decisions.

Status: accepted for implementation; no fleet cutover.

## Boundaries

- `remote-protocol`: typed IDs, operation DTOs, limits, state/error variants,
  serialization and documented legacy encoding. No I/O or provider imports.
- Integrated libraries: auth (identity, policy and read-side adapters) and
  ledger (single-writer durable state and historical projection).
- Planned: authenticated SSH adapter, federation (manifest,
  discovery and MCP invocation), runtime (OS-specific worker, artifacts and
  generic deployment runner).
- Binaries: Watchtower gateway, node agent, CLI. Rust core should run with no
  application installed; provider executables can use any language.
- Watchtower authenticates, routes and reconciles; it does not manipulate
  application databases, perform app-specific operations or replace external
  service credentials. Preserve actual OS privileges and restricted-node
  capabilities.

## Authority

One initial, operator-owned node enrollment and a canonical principal.
Validate the same current authority and authenticated endpoint binding on
subsequent requests; do not invent per-provider or per-operation approval
systems. Credential rotation/revocation, scope, peer identity, ownership,
request integrity, actual resource constraints and external service permissions
remain meaningful checks. Preview is informational. No generalized capability
expansion for restricted relays.

## Delivery

One request identity and payload binding across hops. Persist before dispatch
and at acceptance; reconcile uncertain delivery using the same ID. Never
automatically resend a possibly executed mutation. Preserve historical receipts.
Only resource-incompatible operations serialize; routine health reads and cloud
CI do not reserve a node. Externally visible error shapes distinguish rejected
before dispatch from uncertain outcome. Rollback software does not roll back
external effects.

## Distributed observability (proposal #69)

Instrument control-plane boundaries with OpenTelemetry and propagate context
independently of authorization. Export bounded diagnostic spans asynchronously
to a configurable central backend; its loss cannot affect execution, and
traces are never receipts. See [observability](observability.md) for the
proposed transport, retention and host evaluation.

## Providers

Installers own their manifests, release revision, executable and metadata.
Discover and validate dynamically, route by provider/node, honor declared
capability and ownership. The core does not carry imports, hardcoded
application choices, installation recipes or signing/publication workflows for
Android, Box, OCPP, Odoo, Repo, Arthexis, or other providers.

## Public CLI

See [CLI v1 proposal](cli-v1.md) for the retained Python-compatible operations,
consolidation plan, and shared formatting/mutation conventions.

## Local deployment

See [the local deployment ADR](deployment-coordinator.md) for
repository-owned, pre-existing Ansibler launchers and replacement of dedicated
installers. No independent coordinator or required Watchtower callback. No fleet
change is implied.

## Versions

Preserve public MCP/HTTP and existing internal wire protocol first. Legacy
wire profiles 2/3 are not protocol-v2 negotiation. Use authenticated capability
negotiation before sending a different envelope, never fallback after a
mutation may have been accepted.

## Native budget policy v1 (integrated in #20)

The native request resolves to one of two profiles. An omitted native choice
selects Standard (60 s, 128 MiB, one slot). Explicit Extended selects 300 s,
512 MiB and two slots. Auto requires both positive minima, at most 900 s and
1024 MiB. Raise each dimension independently to the Standard floor. Keep
Standard at the floor and select Extended above either floor. Extended costs
two slots through 300 s and 512 MiB, three if either threshold is exceeded.
Native receipt compatibility requires an exact match to the resolved budget.

| Native selection | Eligible legacy contracts in preference order |
| --- | --- |
| Standard | Ordinary only |
| Extended | standard v2, standard v3, extended v2, extended v3, filtered by both dimensions |

Legacy standard runs for up to 300 s and extended for up to 900 s. Both v2
profiles provide 128 MiB. Their v3 budgets are 512 and 1024 MiB respectively.
For example, Auto at 240 s and 256 MiB resolves exactly to those values with
two native slots. The first compatible legacy candidate is standard v3 with
300 s and 512 MiB. Legacy profile names retain their deployed meaning.

The integrated policy is a pure library function. Future negotiation must authenticate the
peer and check capacity and authority before binding any candidate. Persist
the actual choice before dispatch. Never retry a larger candidate after an
uncertain send. See [future persistence](data-model.md#native-budget-persistence-future).

## Offline verification boundary (integrated in #21)

The operator supplies a protected standalone backup and separately retains
the verification manifest. The offline adapter projects the request family
in one read transaction per pass. Staging takes the destination writer lease
and verifies the second pass before commit. An imported binding establishes
historical identity only. Admission and dispatch stay outside the adapter.
See [migration](migration.md) for preconditions and limits.

## Retained backup verification (integrated in #22)

`LegacyMaintenance` holds the stage writer lease from open through publication
or verification. The operator controls both trees, retains the synced backup
in place and excludes concurrent SQLite users. The lease coordinates stage
writers only. Recheck both images against the prior manifest and the
separately retained marker digest before relying on the result. The marker
cannot select a writer or prove rollback safety after subsequent activity.

## Writer admission (integrated in #23)

The installer supplies a stable per-session byte policy alongside the identity
count. Use the bounded constructors on creation and every restart. A sampled
volume check cannot reserve filesystem blocks. Budget separately for active
work that must finish after admission closes, rollback journals, filesystem
overhead and competing writes. Keep the existing single writer lease and a
stationary private directory. See [writer limits](ledger.md).

## Pending receipts (integrated in #24)

A single writer can have multiple outstanding claims. Before committing a
new identity, estimate the remaining events for the entire ledger including
the proposed row. Refuse new work if it would consume this allowance. Keep
retries and follow-up evidence independent of this admission decision.
The estimate does not allocate blocks or guarantee successful writes.

## Legacy follow-up exchange (integrated in #25)

The transport library loads public metadata for one claimed
ordinary or profiled execution. It releases the writer borrow before channel
I/O. The operation is result with a cursor or cancellation. There is no
submission, command retrieval or retry loop. Use the original v2/v3 budget.

Send one compact JSON document (at most 8192 bytes) then EOF. Read at most
131072 bytes of stdout plus one overflow probe. Require clean channel exit
and strict reply correlation. Once writing begins, an exchange failure
means uncertainty. Only reconciliation can release the validated response.
See [adapter duties](authority.md) and [race handling](ledger.md).

## Unix OpenSSH preflight (integrated in #26)

Prepare one fixed forced-command argument vector from the protected
enrollment and the current principal. Keep account, identity and host file
paths private. Do not log arguments or turn them into a shell command.
Preflight stops before process creation and yields no authenticated call.
See [material requirements](authority.md) and [activation gates](migration.md).

## Linux OpenSSH channel (integrated in #27)

The Linux adapter opens one fixed OpenSSH subprocess for a claimed result
or cancel exchange. It supplies the verified public pins through a sealed
memfd and the private identity through its retained descriptor. The adapter
uses nonblocking pipes, pidfd and eventfd with the exchange deadline.
Readiness waits share that deadline. Synchronous filesystem reads, authority
callbacks, process creation and teardown can take longer.

## Initial legacy submit (integrated in #28)

Authenticate the same OpenSSH connection that will carry the submission.
The writer checks the expected immutable binding, reads the verified private
payload and prepares the bounded frame before taking the durable claim.
Release the writer before sending. A repeated ID with the same binding
returns the prior state once claimed. A different binding is a conflict.

## Linux legacy execution receiver (integrated in #29)

The embedding service supplies a forced-command session, a managed node
identity and a job backend. The receiver checks the effective UID, reads one
bounded JSON request through EOF and dispatches typed submit, result or
cancel operations. Only a validated correlated reply reaches stdout.

## Durable receiver adapter (integrated in #30)

The receiver can commit the node-side binding, private command and one-way
claim in a single transaction before invoking the local runtime. The
installation supplies the writer lease and the stable principal namespace
for the authenticated peer. The runtime owns actual process identity,
signalling and output retention.

## Linux direct child supervision (integrated in #31)

`remote-runtime` pairs the request ID with the observed PID, boot ID,
start ticks and PID namespace identity. When restoring a trusted record,
it opens a new pidfd, compares all identity fields and checks that the
task is still live. A missing or mismatched identity leaves the outcome
unresolved. Reattachment provides a handle for observation only.

The owned child waits on pidfd, a local eventfd and the execution deadline.
Cancellation and deadline can request SIGKILL through the verified pidfd.
Exit code and signal come from the actual child status. The stop
request is carried as separate evidence. This primitive handles one
direct child. Containment of descendants requires integration with a
cgroup or other supervisor before serving shell jobs.

The caller supplies an authorized command with its selected cwd,
environment, privileges and stream routing. The runtime preserves those
settings. Integration still needs to persist identity and outcome through
the node ledger and retain private output under the existing bounds.

The process owner must retain exclusive wait responsibility and use procfs
for its PID namespace. A cancellation or deadline can initiate a stop.
Final wait and cleanup still depend on the kernel completing child exit.
If child exit is ready when a stop is observed, return the recorded exit.

## Native Linux writer bridge (PR #32 preview)

After a durable claim, launch the prepared child and commit its verified
identity with the dispatch event. Wait outside the writer borrow and commit
the actual wait facts with the terminal event before returning a receipt.
A crash between spawn and identity commit can leave uncertainty. The claim
still bars a repeat start. The bridge awaits forced-command integration.

## Durable Linux receiver canary

The trusted receiver can keep a single-slot Linux backend in memory across
requests. It checks the original binding and commits a claim before launch.
The supervisor waits outside the ledger lock and persists the exit evidence
even when no client is polling. Pending cancellation uses the live local
notification handle. After restart, a recovered pidfd can confirm liveness,
while cancellation requires the original supervisor.

The canary accepts only installation-prepared direct children in its
trusted callback. Profiled submissions are refused until the adapter can
enforce their memory and runtime limits. It discards stdio, returns bounded empty output, and
honors persisted result expiry. Shutdown cleans up the child and
reconciles a lost observation as uncertain. No claim is renewed. A
pending notification is in memory until the exit observation commits.
Deployment, descendant containment and private output retention are
separate integration work.

Admission to the canary checks both the current supervisor and the durable
slot before creating a new claim. After reopen, a matching live child still
occupies the slot, including when its result receipt has expired. An absent
task or a different start time releases the slot without signalling that
PID. A claim without a process identity or an inconclusive probe keeps
admission closed pending reconciliation.

## Explicit Linux cgroup v2 containment

The node ledger exposes a contained launch for a dedicated root-owned
cgroup v2 subtree. An installed privileged broker creates one new domain
cgroup per request. The workload account is non-root and has no migration
write access in the hierarchy. A fixed helper blocks on a pipe before
executing the workload. The broker moves that unreaped helper into the
group and commits its process and cgroup identity under the consumed
claim before opening the gate. The writer checks the durable deadline
against the wall clock after commit. The helper clears supplementary
groups and capabilities and sets no-new-privileges, then checks the same
absolute deadline when it consumes the release. Without the helper's
acknowledgement the supervisor has no workload exit to report. This first
adapter accepts an absolute program and arguments with a clean
environment and no custom working directory.

The supervisor waits for the whole cgroup to become empty, including
when its leader has already exited. It uses the kernel cgroup.kill
operation for cancellation and deadline, including concurrent forks.
The ledger retains the actual leader wait status and the whole-tree stop
request separately. Recovery validates the boot, root, group inode and
request before observing or stopping a group. It can stop an overdue
verified group. A missing or replaced group leaves an unresolved claim.
An empty recovered group supplies no wait status and cannot authorize
relaunch. The installation must keep group names exclusive and retain
their directories until durable evidence has been reconciled.

The durable Linux receiver can be constructed with the protected cgroup
root and a configured non-root workload account. It uses the original
claim and binds its effective execution deadline before spawning. A
cancellation request is durable before the local event signal. After
restart it can revalidate and supervise the group until cancellation or
the persisted deadline, with no new leader exit status. An unresolved
group identity keeps admission closed. A verified empty group releases
the single slot, while its original claim stays consumed.

The Linux x86_64 CI job runs the runtime, ledger and receiver cgroup
fixtures on its disposable VM. To run these locally, set
`GWAY_TEST_CGROUP_ROOT` to a dedicated disposable root-controlled cgroup
v2 subtree. A configured but unusable fixture fails the tests. The packaged pilot uses a dedicated unprivileged SSH account and a root
broker with a protected Unix socket. Each end checks the kernel peer UID
before exchanging its bounded legacy frame. The installation pins a
separate SSH host key and gateway key. Output retention and profile
enforcement remain separate. See the [004 pilot plan](pilot-004.md).

## Private terminal output

The contained receiver can opt into private terminal output using protected
installation configuration. The default remains discarding output. The
pinned pilot configuration does not enable retention. Profile versions 2
and 3 remain unavailable on this backend.

Two readers drain the contained process pipes concurrently and retain a
24 KiB prefix of each stream in memory. The receiver publishes the
prefixes once in the same transaction as the terminal event and native
wait evidence. A lost supervisor leaves the claim consumed and cannot
restore its transient output. A full output budget can expire availability
while preserving the observed terminal state and exit code as evidence.

The legacy cursor counts raw bytes across the immutable stdout prefix
followed by the stderr prefix. Pages stop at the stream boundary, preserve
UTF-8 boundaries when possible, and decode invalid bytes with replacement.
A result read uses the receiver's authenticated owner, node, request ID
and exact profile checks. Active results expose no output. Polls of live
terminal results do not rewrite output or lifecycle evidence.

Schema 11 stores at most 32 retained results. The byte admission
ceiling still covers private output and reserves the existing margin for
follow-up evidence. Results expire after five minutes. Startup, new
completions, reads at expiry and an idle broker check perform bounded
cleanup even after the installation disables new capture. The expiry event
and deletion are atomic. Expiry preserves the receipt state and native
evidence, and hides exit and output bytes in the legacy result. SQLite
secure deletion clears freed content in the active database. Protect
backups and rollback journals separately. Schema 10 remains readable
with output retention disabled, without an implicit schema update.

Next, enforce and measure per-request memory and runtime budgets in the
contained backend before admitting either version of the legacy profiles.
