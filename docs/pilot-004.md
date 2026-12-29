# Remote Rust pilot on 004

The pilot exercises synthetic requests alongside Remote Python. Its scope is the enrolled test node 004. The coordinator verifies the host and the official installation route before any host action. Use the separate Rust test enrollment, SSH listener, authorized gateway key, broker unit, private ledger and cgroup subtree. Keep the existing Python endpoint and production routes active.

## Artifact and compatibility

CI builds the native AArch64 package twice against the locked dependencies and pinned Rust toolchain, compares the archives, and exercises an extracted broker on a disposable ARM64 VM. The archive contains the broker and relay executable, the isolated systemd unit, configuration examples, the source commit and the glibc symbol requirements. The CI artifact includes a SHA-256 checksum for the archive.

- Pin the independently reviewed commit and verify the archive SHA-256. Confirm 004 uses AArch64 Linux, the package's required glibc symbols, systemd with cgroup v2 delegation and working `cgroup.kill`, and the packaged paths for `sshd`, `setpriv`, `sh` and GNU `date`. Stop if the package, host identity, host readiness or approved installation route cannot be verified.
- Record a read-only baseline of Python and other services, active routes, and existing receipts. Confirm the dedicated state volume has ledger and rollback-journal headroom. Rehearse the install and rollback on a disposable VM before host activation.

## Dedicated services and identities

Install the archive contents at their specified paths through the approved official route. Install a root-owned, mode-0600 broker configuration at `/etc/gway-remote-rust-pilot/broker.json`. Provision distinct non-root SSH and workload accounts with separate UIDs and groups, assigned exclusively to this pilot. The workload account needs no login or access to the SSH account's group. The broker fixes its own state and socket paths and requires membership in the packaged unit's delegated cgroup.

Render the provided SSH configuration for a dedicated pilot interface and port. Use a separate host key and authorize only the enrolled pilot gateway key. Store the pinned host key in the pilot client's known-hosts file. Start the listener as a separate service using `sshd -D -f` with this config and run `sshd -t -f` before activation. The route and SSH account are configured by the official installer, outside the broker package. Keep the broker config, SSH keys and authorized-keys file under root ownership. The SSH account needs read access to the authorized public key and traversal of its parent directory. Production SSH configuration is outside the pilot.

The forced command runs the unprivileged relay regardless of `SSH_ORIGINAL_COMMAND`. Request and reply wire bytes retain the legacy format. Local handoff uses one EOF-delimited request and one reply per Unix socket connection. The broker verifies the original SSH account's kernel peer UID and validates the frame and pilot node. The relay verifies the peer is root. The bounded dedicated ledger records the claim before launch. The v2/v3 profiles and deployment operations are unavailable in the pilot. The unit's memory and task limits apply to the whole broker hierarchy. The contained worker discards process stdout and stderr.

## Pilot and rollback

1. Start the isolated broker and listener only after artifact and host verification. Submit synthetic requests from the authorized test client. Check duplicate correlation, exit code with empty output, timeout, cancellation with descendants, and restart recovery without replay. Compare Python availability and unrelated services against the baseline.
2. At the end of the pilot or after a failed check, disable test admission at the pilot listener. Preserve the private Rust ledger and receipts. Allow verified groups to finish or cancel them through the still-running broker. Stop the broker unit after drain, or stop only its dedicated cgroup hierarchy if containment requires it.
3. If the ledger has an interrupted rollback journal, leave it with its database and use exclusive offline maintenance. A lost wait leaves uncertain evidence. Preserve that evidence and reconcile by ID before any further action. Never resend these requests to Python.
4. Disable the dedicated listener and broker using the official route. Keep the pilot data for reconciliation and rollback evidence. Verify the original Python service and routes against the baseline before closing the pilot.

## Existing deployment catalog integration

The normal deployment remains an application of the Python node's
installed-provider catalog. Keep `gway_remote` as the Python application
and introduce `gway_remote_rust` as a separate declaration. The current
004 quality path in Remote Python limits accepted application IDs through
`manual_deploy_policy.QUALITY_APPLICATIONS` and reads protected
`<application>.deployment` records in `quality_deploy`. Its schema 1
requires a full Git revision, protected checkout, and a runner within
that checkout. Quality registration also verifies the exact runner
SHA-256. Adding the archive to the Rust repo does not register it or grant
installation authority.

The existing official owner workflow must authorize this application
for the quality node and provision its pinned runner. The runner needs a
reviewed way to consume the merged ARM64 CI artifact, verify its digest
and source revision, and install or reverse only the pilot paths. The
provider declaration by itself cannot enable that privileged operation.
Verify catalog discovery and the official preview before starting a
deployment. Retain the original deployment ID and reconcile an uncertain
result under that ID.

For the pilot client use `LegacyEnrollmentSource::new_pilot` with a
dedicated locally protected pin file and a separately attested numeric
node ID and approved nondefault port. The API takes trusted installation
input, rather than a port supplied by a request. The port participates in
route revalidation and the OpenSSH login diagnostic. The normal Python
node remains enrolled on its current route and retains its original host
key and port. Use another host key and separate credentials for the
pilot. If deploying with a dedicated Rust client, the existing
Watchtower transport need not carry pilot traffic. Using Watchtower as
the Rust pilot client requires support for the separate enrolled
endpoint and port in its owner-controlled transport as a prerequisite.

## Quality deployment recipe

The official quality registration playbook accepts the merged ARM64 archive
and its independently reviewed archive SHA-256. It stages the bytes and a
root-owned plan beside the fixed root copy of `quality-deploy`. It verifies
the copied runner against the reviewed runner SHA-256 before publication.
The existing registry still controls admission. Its checkout revision must
also be the commit recorded inside the archive.

Prepare the dedicated accounts, broker configuration, SSH host key,
authorized test gateway key, and the rendered dedicated listener
configuration through the existing owner route. The installer requires
the exact listener template with a private IPv4 address and a separate
unoccupied port. The installed program accepts no caller-selected paths.
It uses the existing owner sudo authority and adds no sudo rule.

The transaction is for first activation or an already rolled-back pilot.
It refuses occupied pilot files, service names, or an unresolved
transaction. The runner verifies archive bytes, ARM architecture and exact
commit, then starts only the two pilot units. A root-owned activation
record under the protected pilot configuration binds the installed bytes,
service invocations and listener to the commit. The independent quality observer checks that evidence before
reporting health. Stop on a missing or mismatched observation.

Rollback closes the dedicated listener, checks that request groups have
drained, stops only the Rust broker, and removes the files recorded by the
transaction. It retains the private ledger and the staged artifacts.
Activation failure takes the same rollback path. An interrupted activation
leaves a journal for explicit reconciliation. The current Python listener
and package pointer are outside this transaction.


## Recover the installed 004 listener after a reboot

The fixed recovery entry point is separate from the fixed installer.
Provision the reviewed `quality-deploy` bytes at
`/usr/libexec/gway-remote-rust-pilot-quality-recovery` through the existing
authorized owner route. Verify the recovery runner and unit bytes against the
reviewed recovery commit. Leave the existing installer, deployment pin, staged
ARM64 archive and activation transaction on the installed revision.

The authorized owner stages a root-owned mode-0600 recovery plan at
`/var/lib/gway-remote-rust-pilot-quality/listener-recovery.json`.

```json
{
  "revision": "<installed artifact commit>",
  "reservation": "<owner-verified address reservation identifier>",
  "address": "10.254.99.7/32",
  "interface": "lo",
  "ledger_id": "<owner-verified installation ledger ID>"
}
```

The reservation identifies an external inventory check. The runner checks
the exact local address, route, port and nftables table. A route via a
gateway does not attest a reservation. Recovery compares the committed
SQLite ledger identity with the protected plan and, for new installations,
with the identity in the protected installation record associated with that artifact. The activation receipt keeps its existing schema. Another valid ledger
at the same path fails this check before any network or receipt update.

For older receipts with no ledger ID, use the verified recovery runner's
`--inspect-legacy-ledger` operation under owner coordination. It reports
the observed ID and SHA-256 read-only, without changing the old evidence
or treating the observation as proof of provenance. Reconcile those values
against independently retained activation evidence or a verified ledger
backup. If the original identity cannot be established, leave recovery
disabled. Obtain explicit authorization to record the independently
reconciled ID in the protected plan. The first successful recovery archives
the old receipt intact before recording new service invocations.
A replacement ledger with the same schema is insufficient. The recovery
must match the original ledger ID and leave the old receipt unchanged.
Treat the live inspection and the post-start SSH receipt as separate
observations. Neither supplies missing activation provenance.

Provision the reviewed `40-recovery-loopback.conf` at
`/etc/systemd/system/gway-remote-rust-pilot-ssh.service.d/40-recovery-loopback.conf`
and the dedicated recovery unit before enabling it. Run systemd daemon
reload using the owner maintenance route. The recovery unit expects
`nft` and `bpftool` and verifies the Linux cgroup interface attachments
before the listener can bind and again before recording success. Its narrow nftables rule guards the address
during startup. The socket's service cgroup remains restricted to loopback
during normal nftables reload, even if that reload clears the dedicated
table. Restart the recovery unit to reconcile the verified running
listener and restore its owned nftables rule.

The hosted ARM64 test exercises the installed listener and rejects a
substituted ledger. On systemd builds without the BPF framework it
verifies that recovery refuses before configuring the address.
The separate network-isolated Debian QEMU test enables the real recovery unit,
reboots the guest, reloads the guest firewall, calibrates an inbound
non-loopback path on a separate socket and checks the original
authenticated receipt before and after reload. It also checks rollback.

For rollback, disable and stop the dedicated recovery service before
invoking `--rollback-listener-recovery` on the fixed recovery executable.
It stops the pilot listener and removes the owned loopback address before
removing its ingress guard. Remove the reviewed drop-in only after rollback
completes. Preserve the activation archives, execution ledger and any
ownership record needed for a failed rollback. Run this operation before
the original full pilot rollback.
