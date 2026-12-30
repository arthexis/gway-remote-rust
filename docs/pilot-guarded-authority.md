# Opt-in pilot continuity authority

The guarded broker validates a clean checkpoint while acquiring the
bounded writer session. Before binding its socket it exclusively locks the
separate authority and syncs a permanent spent marker for the exact
activation. A crash at any point after the marker is created cannot resume
mutations under that activation. A partial marker also blocks restart.
The guarded mode refuses to create a missing ledger and does not fall back
to the legacy socket. The original broker and relay remain available only
to explicitly unguarded installations.

The owner provisions a root-owned, protected dedicated mount at
`/var/lib/gway-remote-rust-continuity` with a stable `fence.lock`, a
version-one `activation.json` containing `generation`, `ledger_id` and
`image_sha256`, and a controlled group for read-only access by the trusted
relay. The broker requires a different filesystem from the ledger.
Different devices alone do not establish independent custody. Keep this
mount outside the ledger rollback domain and protect both paths and the
lock inode. Only the existing deployment authority may issue new
generations and authenticate and publish checkpoints. It must retain spent
and revoked markers across backup and restore. The broker cannot seal a
new checkpoint or authorize its own reopen.

For each dispatch the broker holds a shared authority lease, including
through the synchronous claim, process gate and Unix-socket reply. The
guarded SSH relay holds the same generation's authority lease through
its output flush. Compliant revocation takes the exclusive lock and
creates and syncs `revoked-<generation>` before releasing it. In-flight
operations finish under their existing lease. A later lease fails if the
activation, authority directory, lock identity or revocation status has
changed. The authority has already been consumed before any ledger change,
including background reconciliation. Terminal observation from an already
running process remains evidence even if the authority was later revoked.
Revocation is not cancellation. Stop the listener and broker on a relay
that does not release its lease. Do not bypass the lock.

The disposable QEMU fixture provisions distinct SSH and workload UIDs,
uses the real broker and guarded relay, and retains markers on a separate
virtual disk. It checks the revoked live broker, replacement with an intact
pre-claim image, reopening from the current checkpoint under a new
generation, then kills the broker after a durable claim while a test-only
ptrace delay holds process execution. It verifies that the claim survives
without the worker's execution marker and that restart remains closed
across a real reboot. The exercise uses a synthetic owner and an exact
package. It does not supply the production checkpoint authority,
namespace migration, or site evidence that all old admission paths are
retired. These remain prerequisites to the physical activation plan.
