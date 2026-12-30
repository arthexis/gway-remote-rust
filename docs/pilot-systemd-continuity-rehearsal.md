# Real broker systemd continuity rehearsal

Run the packaged x86-64 Rust broker and relay on a disposable hosted Linux
VM. The workload, SSH relay and external checkpoint custodian have distinct
UIDs. The listener uses its own loopback address, exact known-host pin and
one fixture enrollment. The controls reject an old SSH key and a retired
UID, and verify that the actual command ran as the configured workload UID.

The external fixture controller adds a sealed-image precondition to
systemd and invalidates the checkpoint before the synthetic submit.
The installed Rust relay runs inside a shared fence acquired by the test
forced command and held through response handoff. The rehearsal tries to
revoke that fence during a real SSH response. It restarts the actual
broker against dirty, old and current images, then retires it while
preserving the current ledger and a separately held archive fixture.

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
