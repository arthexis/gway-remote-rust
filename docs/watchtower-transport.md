# Watchtower execution transport

The Watchtower gateway owns authentication and admission. Call the adapter
with the current authenticated principal, after the existing admission
decision. The owner configures a dedicated enrolled Rust node ID, host key and
separate SSH port. Keep the Python dispatcher as the default for existing
enrolled IDs. The Rust endpoint requires ordinary execution on a managed
node. Profile negotiation, elevation and typed execution context remain
outside this transport increment.

1. Open the authoritative gateway ledger before serving. Consult durable
   ownership before interpreting the protected installation configuration.
   Commit first ownership before returning a dispatch route. A new Python ID
   gets one dispatch decision. A prior Python ID returns only a reconciliation
   reference. Retained Rust ownership denies a new dispatch if the selector or
   enrollment is missing.
2. Authenticate the actual pinned SSH connection. The gateway revalidates
   enrollment and the current principal through its existing authority. Bind
   the request from that connection, then commit the reservation and the
   single dispatch claim through the existing writer. Release the writer
   during SSH operations.
3. Persist the correlated observation. On lost or uncertain evidence, look
   up the original request ID using its committed gateway ownership and
   reconcile with the original backend. Followups use durable ownership
   across configuration changes.
   Preserve Rust ownership and its enrolled route through admission closure
   and drain. If the owner or enrollment no longer matches, fail closed.
4. Return the projected durable receipt. Carry its recorded state and any
   observed exit code independently. The Rust adapter exposes receipts only.
   Python keeps its existing result and output authority.

This library supplies the client channel and ledger transitions. Wiring the
public Watchtower entry point, opening a pilot listener through Watchtower,
and changing any production configuration are separate changes.

## Python history and the dispatch boundary

1. Close submissions at the original Python authority and drain any work
   that can still create ownership records. From that stable authority,
   project all retained request IDs, their principals, and their node IDs,
   including pending and uncertain requests. Keep the original backend
   available for authenticated result lookup. Compare the imported set with
   the source before cutover. Missing coverage, conflicting ownership and
   rows without trustworthy identity block activation.
2. In the private lab, open the pinned Python gateway-requests revision 6
   authority with the original fence token. Use a stationary rollback-mode
   database. The reader takes a SQLite immediate transaction without
   waiting for another writer and reads ownership from Python's requests,
   periodic-health and purpose-specific probe tables. It includes reserved,
   dispatching and uncertain requests. Periodic identities keep their original
   node and deterministic slot ID. Purpose-specific probes retain their
   original principal and fixed Python node. Compare the independently prepared
   inventory as an exact set of tuples, then verify the persisted tuples
   in the same destination transaction that initializes the gateway.
   Keep the source lock until that transaction finishes. Missing,
   additional, duplicate or different tuples block the import.
3. The ledger stores only the historical ownership tuples. An empty
   snapshot is appropriate for an authority with no retained IDs. The
   reader releases its transaction and leaves the Python admission fence
   in place. After cutover, all new Python and Rust submissions pass
   through the same writer. Preserve it on restart or rollback and never
   recreate it as an empty store to resume service.
4. A historical ID returns a Python lookup handle even when its node now
   has a Rust selector. A fresh Python ID receives its one dispatch decision
   after ownership is committed. After restart, the existing assignment
   yields the same kind of lookup handle with assigned ownership. Neither
   kind of handle carries a command.
5. Revalidate the current principal for the lookup. Read through the
   original Python result authority and correlate the reply to the same
   node and request ID. A missing receipt or an unavailable observation
   leaves the outcome uncertain. In particular, a crash after the ownership
   commit and before dispatcher handoff proves ownership alone. Preserve
   the ID and reconcile from the original authority; an uncertain result
   never starts a second dispatch.

All three namespaces use the same writer to reserve IDs in the lab.
An existing health ID can only be reconciled through its original Python
authority. At initialization the gateway seals the complete, trusted
timer-node set. Ordinary and purpose-specific assignments reject an ID
derived for any node in that set, even if its slot has no retained row.
The scope survives reopening. An unenrolled timer cannot add its node
or gain admission by claiming a slot. A change to the timer-node set
requires another validated cutover that checks preserved ownership.

The pinned Python baseline has an insertion fence for ordinary requests
and periodic receipts. It needs guards for purpose-specific probe
insertion and periodic retention deletes before a cutover. The lab
installs those guards on its synthetic source, and the Rust reader
requires them before accepting a cutover. Existing Python result handlers
can reconcile already claimed work while the guards block new ownership.
The durable fence stays in place across a process restart. Field wiring
must move all three admission points to the shared writer before releasing
the old fence. Keep the original Python result handlers available. The
lab does not wire these guards or the admission handoff in production.

## Remote lab and later field pilot

The hosted Linux lab uses two network namespaces joined by a veth pair. Their
private addresses are on the pair, with no default routes. A disposable
OpenSSH client authenticates the pinned server on the far endpoint. The test
rejects a foreign key, loses a dispatch observation, reopens the gateway ledger,
removes the Rust selector, then restores the route to reconcile the original
ID. It also runs the broker deadline through the same network.

A field run requires an independently reviewed coordinator, a verified
Python ownership cutover, and a separate activation decision.

For 004, agree the exact private endpoint, approved Watchtower source and
separate enrolled host key. Limit access to that source, install the dedicated
gateway identity without changing Python credentials, and preview the official
004 listener change. Admit one synthetic request and verify its transport,
terminal receipt, timeout and cancellation alongside a healthy Python route.
If the listener or peer cannot be verified, close Rust admission and keep the
ownership ledger and pins available for reconciliation. Reverse only the
dedicated listener and its access rule after draining the pilot. Retain stable
IDs and receipts for uncertain dispatches.

Python gateway schema 7 seals the timer inventory at the first configured
admission. A changed inventory requires a verified handoff. The cutover reader
compares that inventory, the persistent fence and the exact ownership tuples
before creating the destination. Python retains a periodic identity after
pruning its receipt and Rust imports that identity without receipt payload.
If a pre-registry clock is present, slots below its recorded retention boundary
could already have been purged. Their original claims and outcomes are unknown.
The sealed inventory still reserves their deterministic namespace. An absent
clock gives no evidence about what was pruned, and previously removed nodes
outside the sealed inventory cannot be reconstructed from this evidence.

The retained data is one bounded-width identity row and its key index per timer
slot. At a five-minute interval, budget up to 105,120 rows per node per 365 days,
or 3,363,840 rows for 32 nodes, plus ordinary and fixed-purpose probe
identities. Measure DB, WAL and index bytes on the chosen filesystem before
setting a row or byte budget. The import applies an explicit row count limit
and can also use the destination writer byte budget. A failed check leaves the
Python hold in place. Registry compaction remains outside this handoff.

The lab destination starts staged, with all three admission paths closed.
Release first commits the destination identity and the distinct pilot in the
frozen Python authority, then opens the same destination. Before that first binding, the complete
ordinary and health ownership sets must match the frozen source. At a restart in
between, retry only that destination and pilot. Both inventories stay pinned.
The original Python database continues serving historical observations under
its hold. A failure never clears the hold or authorizes a second destination.

For rollback, persist draining first to close all three admissions. Issued
send permits hold the exclusive writer lease until completion or discard.
The writer can enter Python-only admission once all permits have been released. Python admissions use
the same writer and the same trusted ingress. The pilot stays reserved, and
existing Rust IDs remain eligible for observation and cancellation via their
original route. A claim without a receipt remains uncertain. Reopening the old
Python database for independent admission would lose the common writer's new
ownership decisions and is outside this rollback procedure.

The hosted fixture imports one node-year (105,120 synthetic identities) as a
bounded sample. It takes source main-file, index and peak WAL measurements while
batching 4,096 rows, checkpoints and closes WAL before import, and reopens the
bounded Rust destination. Imported identity rows do not reserve request-event
headroom because they have no execution lifecycle in the destination. The
destination still applies the event budget to real request rows, including
uncertain claims. Size a protected filesystem for both images, source WAL
during recovery, rollback journals and independent free-space headroom. The
test's row and byte bounds are fixture settings, not installation guarantees.
