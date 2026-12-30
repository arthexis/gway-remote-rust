# Real broker systemd continuity rehearsal

Run the packaged x86-64 Rust broker and relay on a disposable hosted Linux
VM. The workload, SSH relay and external checkpoint custodian have distinct
UIDs. The listener uses its own loopback address, exact known-host pin and
one fixture enrollment. The controls reject an old SSH key and submit the
same known receipt frame with two OS peers. The enrolled relay succeeds
through SSH. The retired UID has temporary DAC access via the socket group
and receives no reply from the broker. The workload also verifies its
configured UID from inside the synthetic command.

The external fixture controller adds a sealed-image precondition to
systemd and invalidates the checkpoint before the synthetic submit.
The installed Rust relay runs inside a shared fence acquired by the test
forced command and held through response handoff. The rehearsal tries to
revoke that fence during a real SSH response. It restarts the actual
broker with a dirty checkpoint, a missing checkpoint and an older intact
image, and accepts the current sealed image. It then retires the service
while preserving the current ledger and a separately held archive fixture.

The controller and the forced-command shell are lab-only. The checkpoint
is taken while systemd is stopped. This does not wire independent
continuity under the Rust writer lease or make the claim-to-process
release atomic with external invalidation. The test checks a real
systemd service restart, not a real reboot of the VM. The sealed image
digest is distinct from the long-lived installation identity.

The proposed single physical cutover must use the same rehearsed protocol
with the production guard integrated into the actual broker, launcher
and authenticated reply path. In particular, any proposed package needs
a fresh review with the prior routes verifiably retired, both histories
protected and a current checkpoint independently authenticated. Verify
the authorization and rollback plan before enabling only historical
lookup. Send an execution canary only after verifying continuity,
generation identity, safe process release and rollback in a disposable
deployment and obtaining authorization for the exact physical change.


## Integration gate from the independent review

This evidence belongs to the disposable lab and its exact packaged broker.
The foreign-key negative targets the newly configured listener. The
retired UID control exercises the packaged broker's Unix peer check,
including when filesystem permissions permit a connection. The synthetic
archive digest and current ledger bytes are compared after retirement.
A separate local custodian UID protects the fixture's checkpoint from the
worker. Independence from rollback of the whole machine requires an
external continuity authority.

The fixture's shared lease wraps a forced command and extends to its
response handoff. The root broker still accepts its legacy protocol on
the socket from the configured relay UID. Before any rollout, move the
decision into the broker and give the packaged relay a generation-bound
authority relationship. A missing, expired or revoked permit must be
rejected on direct as well as SSH ingress. Test a valid request from the
enrolled UID with the authority unavailable to prove the broker itself
enforces that rule.

Integrate the independently retained checkpoint under the writer session
before announcing service readiness. Provision new storage only under a
separately authorized installation transaction. A known installation
with missing storage, stale continuity or no authority remains closed.
Invalidate the clean checkpoint durably before any mutation. Bind the
durable claim and process release to the same live generation fence.
Loss of that fence prevents release or leaves an uncertain claim for
reconciliation, with no replay. Publish a new clean checkpoint only
after a verified drain. Systemd must keep the listener closed until the
broker owns the validated writer and can enforce the gate.

The next disposable deployment must use the actual Rust writer,
launcher and receipt path. Exercise authority loss before claim, after
claim but before release, during reply delivery, and after a physical
reboot of that deployment. Verify rejection of rollback of the ledger
and of older authority epochs, preserving both histories and retiring
only new owned resources. Site rollout still needs separately verified
old-route closure, archive custody, enrollment evidence and the
authorized site-specific rollback.
