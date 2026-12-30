# Fresh execution generation when legacy admission history is incomplete

This fallback is a design for a separate authorization. The observed legacy
baseline remains the preferred route when its independent census can be
verified. A new generation neither completes that census nor proves the
historical installation identity. It never promotes the old ledger to a writer.

## Retire the old admission authority

1. Enumerate and close the authorized SSH relay, direct broker socket and
   any owner or maintenance admission route before creating a new writer.
   Seal the route inventory and its independently verified closure under the
   existing owner authority. Verify listener and broker startup policy, socket
   ownership and allowed peer credentials. Revoke the retired execution
   enrollment. A missing route or unverifiable owner path blocks the cutover.
2. Drain and verify groups, peers and pending work. A live or unverified
   execution blocks opening the replacement. A historical request whose
   terminal result cannot be determined retains its uncertainty. Persist
   the observed old ledger in read-only custody with its preserved evidence.
   Do not attach it to the new execution service, its worker identity,
   its mount view or its broker socket.
3. Archive lookup, if separately authorized, uses its own process and
   read-only identity, endpoint and receipt owner checks. It has no dispatcher,
   cancellation or mutation path and does not reconnect the old broker.
   Publish only receipts that can be independently established. If that
   evidence is absent, keep the archive inert and lookup closed.

## Open only the new generation

Use fresh enrolled SSH keys, a distinct broker and relay identity, and a
separate listener, Unix socket, state path and protected ledger identity.
Keep all changes under the existing deployment authority. Make a
generation-scoped execution reference mandatory at every new ingress,
including direct socket handling and submission retries. The full reference
contains a fresh installation generation and a new ID. Negotiate that
format explicitly. Reject the entire legacy framing and all unscoped
references. A legacy request cannot become new merely by passing it
through a new gateway or adding a generation label. The authenticated
new issuer must mint a fresh scoped identity rather than translate or
replay an old request. Also exclude any observed legacy ID values,
including uncertain ones, if they are presented with new framing.

An unused prefix in the old ID format is not evidence of disjointness.
Legacy could have admitted any valid ID in that format. The namespace is
the complete authenticated execution identity, and must be bound to the
enrollment, node and digest in the new protocol. Numeric equality of an
opaque inner value never makes an unknown historic execution equivalent
to a new authorization. If an interface must reject every unknown
historical inner value too, a complete historic census is still required.

## Restart, races and reversal

The new broker starts closed. Verify the current startup generation,
protected activation evidence, old route closure and archive custody
before opening an admission gate. Use the single writer's transaction to
fence reservation against closure and deduplicate the full scoped ID.
Fence the transition from claim through process release as well: a
reservation alone confers no dispatch permission after closure. Movement
of the fence during that transition cancels release or leaves uncertain
evidence for reconciliation without replay. A direct socket attempt is
accepted only with the authenticated current relay's verified OS identity
and exact framing. The fixture supplies the verification result from
outside the request; the production check has to be exercised separately.

Rollback first closes the new gate and retires that generation before
draining or reconciling its worker. Preserve its claims and receipts as
well as the legacy archive. Remove only new installation resources once
drained. Rollback does not reopen the old broker, resurrect an earlier
namespace or copy an old ledger over newer receipts. REST or SSH retry of
a prior claim returns the existing authority's evidence if available.

The synthetic Rust fixture uses separate SQLite files and independent
connections. It covers legacy and uncertain replay, wrong generation,
direct access, stale startup, missing or lost fence, racing rollback and
preservation of both histories. It does not start processes or provide
production admission. Before approval, exercise actual credential
rejection, direct sockets, process-gate races, restart and rollback in a
disposable deployment. A real rollout requires independently verified
closure of all old routes and explicit authorization for the new generation.

## Decision and isolated process evidence

The owner accepted this architecture as the fallback for an incomplete
legacy census. This is a design decision. Physical cutover requires a
separate authorization for the exact pilot and its rollback.

The Linux socket fixture exercises real processes, a kernel peer-credential
check, an outstanding legacy process, removal of the old socket, direct
connection rejection, legacy framing rejection and closed restart. The
fixture pins a live relay PID to make same-UID direct attempts distinguishable.
Production still needs distinct deployed UIDs, new SSH credentials and
proof that the sealed route inventory matches the installed configuration.
The socket fixture and the SQLite race fixture are separate. They do not
establish an atomic fence through release of a real command.

An activation plan must name the exact archived image and cutoff, the old
units and socket that will be disabled, the checks for no remaining old
worker or process group, and the new enrolled key fingerprints, writer,
listener and artifact. It must require verification of the clean restart
and of both histories after a rollback. Preserve the old ledger without
mounting it into the new worker. If the planned closure or independent
checkpoint cannot be verified, stop before opening admission. Rollback
retires the new generation and never reopens the legacy execution route.
