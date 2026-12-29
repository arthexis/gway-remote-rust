# Isolated Linux profile pilot recovery

Profile activation needs an explicitly approved maintenance window. Verify
enrolled identity, the exact signed or reviewed package, a healthy Python
service, and enough physical space for both SQLite images, rollback journals,
and independent headroom. Use a fresh schema-13 ledger. The broker does not
migrate an existing ledger under profile configuration.

Check the kernel boot flags and that the memory and pids controllers are
available and delegated through the full visible hierarchy. A boot policy
disabling memory cgroups requires a separately reviewed boot configuration
change and a planned reboot. A unit memory limit cannot substitute for the
missing controller. Revalidate Python and the Rust legacy pilot after reboot.
Use a dedicated broker subgroup and a reviewed parent budget that leaves
headroom above the largest admitted profile, including broker overhead and
other services. Set an explicit swap policy. MemAvailable is a point-in-time
observation. Qualify each profile within the approved hardware budget.

## Proposed physical canary for operator approval

1. Record the enrolled identity, exact candidate artifact and current Python
   and Rust baseline receipts. Record the root-owned unit, broker configuration
   and current ledger identities. Keep the existing Python and Rust listener
   configuration available for recovery.
2. Approve the exact boot configuration change and reboot separately. Preserve
   the original boot configuration and a recovery console or equivalent
   recovery route. Re-identify the same node after reboot. Verify that Python
   and Rust legacy execution still return correlated receipts.
3. Verify cgroup v2 memory and pids controllers through every ancestor, the
   dedicated broker subgroup, actual memory and task headroom and the explicit
   swap policy. Check protected storage for both ledger images and reserve the
   approved recovery margin. Stop if any evidence is unavailable.
4. Require a reviewed allowlist that admits only Python wire v2 Standard
   (128 MiB, 300 s, 32 tasks). The current profile enable switch accepts all
   compatible profiles. A client convention alone cannot enforce this canary
   restriction. Keep v2 Extended and both v3 profiles closed.
5. Stage the exact reviewed package and a separate empty schema-13 ledger.
   During the approved window, fence admission, drain the Rust broker and
   establish the persistent hold below. Keep Python available. Record hashes
   and ledger identities before moving files. Verify the selected config,
   subgroup and ledger agree before releasing the hold. A recreated or missing
   file, changed package or unverifiable control hierarchy is a stop condition.
6. Run one synthetic v2 Standard canary with correlated submit, poll and
   terminal receipt. Review the observed time, memory/task controls, native
   wait evidence, output retention and Python health. Any unexpected state,
   unknown ownership or health change leads back to the persistent hold and
   recovery. Reconcile each existing request ID without resubmitting it.

## Recovering a stopped switch

Before moving either image, stop the Rust pilot, verify it has no in-flight
work, and install a persistent start assertion in a dedicated drop-in under
`/etc/systemd/system/gway-remote-rust-pilot.service.d`. The official installer
already owns the regular unit at `/etc/systemd/system/gway-remote-rust-pilot.service`.
Keep that unit byte-for-byte. A persistent mask at the same path would
conflict with the installed unit. Leave Python, its credentials and its listener
running. Keep the prior Rust configuration and the profile configuration
separately, with exact hashes. Record the two SQLite image hashes only while
the pilot is stopped and no sidecar or other writer is present. Both images
must stay in the protected state directory on the same filesystem, under the
existing writer exclusion lock. The hold record is private and records the
machine, installed unit and executable hashes, both ledger hashes, the
baseline configuration hash and the identity of the exact persistent assertion. Synchronize the drop-in
and hold record, reload systemd, verify the effective unit and loaded drop-in,
and check the broker stays stopped before moving either ledger. An existing
conflicting override or provenance record requires operator recovery. A
runtime-only drop-in or mask under `/run` is insufficient across a reboot.

| Observed names under that lock | Recovery action |
| --- | --- |
| Profile image at the live path and legacy image parked | Verify both hashes, move the profile image to its unused archive name and sync the directory. |
| Live path absent, profile archive present and legacy image parked | Verify both hashes, move legacy back to the live path and sync the directory. |
| Legacy image live and profile archive present | Verify both hashes. Restore the baseline service configuration and remove the profile-only override. |
| Any other combination, a mismatched hash or a journal sidecar | Keep activation inhibited and use the approved recovery procedure. |

Release the assertion and start the baseline Rust service only after the selected live ledger
and its configuration agree. Verify that the loaded drop-in is the exact recorded file, the machine and installed files match provenance, and the original
configuration and the archived image match their hashes. Archive the hold record only after the baseline config and ledgers verify,
synchronize the state directory and remove only the recorded drop-in. A
reboot after archiving the hold may start the already verified baseline.
If the drop-in is still present, verify its provenance before removing it. Confirm the original legacy receipt via the
existing route and verify that the schema-13 archive still holds the matching
profile receipt. Previously assigned profile IDs remain owned by the archived
authority. Preserve that history and keep profile admission closed during
rollback. A later forward switch needs the same archive or a reviewed merge
of ownership and receipts.

The disposable broker fixture exits separate helper processes immediately
after each synchronized rename, verifies that activation stays blocked, and
resumes against both recorded hashes before starting the baseline service.
A separate network-isolated QEMU guest reboots after each rename, checks
three distinct boot IDs and resumes under the same start assertion before it starts
the baseline fixture and verifies both receipts. The guest uses synthetic
ledgers and services. The hosted systemd/SSH fixture covers the real broker
rollback separately. Both helpers are test-only.

### Boot change and rollback decision checklist

1. Obtain written approval for the exact enrolled quality node, change window,
   one reboot and console recovery. Record the installed Rust artifact and
   original boot selection, effective kernel command line, Python health,
   ordinary Rust result, ledger identities and relevant service settings.
   Stop if the effective boot entry or the recovery console is unverified.
2. Identify which configuration actually supplies the boot arguments. Inspect
   the active mount layout and loader configuration. Resolve the real backing
   file or entry, including any include or generated configuration. Record its
   device, path, contents, mode and SHA-256 under protected maintenance access.
   Keep a verified off-device copy and an independently bootable prior entry
   or a tested console recovery path. A presumed firmware path is insufficient.
3. Under the boot-change approval, prepare an edited copy that removes only the
   observed `cgroup_disable=memory` token. Preserve all other arguments, the
   original format and the active entry selection. Compare and record the exact
   before/after diff and hashes. Follow the identified loader's supported
   update and synchronization procedure. Keep the Rust pilot in its baseline
   configuration during the boot change. A profile switch is a separate
   blocked operation at this point.
4. Reboot only within the explicitly approved window. Verify the enrolled
   identity and a new boot ID. Confirm the changed effective command line,
   the real cgroup v2 memory and pids controllers along all relevant ancestors,
   the Python service and an ordinary Rust correlated receipt. If boot, identity
   or baseline health fails, use the verified console or prior boot entry.
   Restore the exact prior boot file or entry and verify its saved hash. A
   further reboot requires the applicable recovery authorization.
5. Reassess physical RAM and measured headroom with Python left active. Size the
   parent limit to the measured hardware and account for broker and sibling
   workload usage. Confirm the effective swap policy as well as memory and
   tasks. Reject the rollout if the canary allowlist, resource floor, disk
   budget or independent restart/rollback evidence is missing. Keep v2 Extended
   and both v3 profiles deferred.
6. Only after a separate canary authorization, deploy the exact reviewed
   artifact and stage a new protected schema-13 ledger while retaining the
   verified older ledger. Confirm the broker explicitly selects
   `canary_v2_standard`. Use the persistent start assertion above before any
   ledger switch, with the original unit and Python path untouched. Verify a
   fresh synthetic v2 Standard request through its correlated terminal receipt.
7. If the profile trial fails after the boot change was otherwise healthy,
   keep the Rust broker inhibited and restore its baseline service and ledger
   under the documented hold. Keep both ledgers. This service rollback does
   not require undoing the boot change. Restore the boot entry separately only
   when called for by the approved recovery decision.
