# Approved owner job for the node exec multiple demand audit

This proposal connects the existing opt-in Rust auditor to a protected
handoff. The consumer is implemented in Remote Rust. An upstream custody
issuer, a job registration and a live run require separate approval.

## Source and ownership

The authenticated Watchtower catalog was inspected for capabilities only.
Its source-status operation provides reliability summaries, and node_result
resolves individual receipts. The node file download is a bounded raw export
from a provisioned directory. None provides this historical-ledger handoff.
Artifact downloads and generic execution are outside the proposed route.

Use the existing authorized backup service if its owner can attest an
already finalized SQLite image for the exact historical Watchtower ledger
and authorize this restricted analysis inside custody. A backup of a node
or an unverified copy of a serving database is insufficient. If that image
does not exist, the backup-service owner must approve a typed acquisition
for this single source. A custodian with existing ledger-read authority can
use a consistent SQLite backup protocol from a read-only source connection,
inside the authorized source environment, with a separate destination and
a bounded deadline. The acquisition must account for committed WAL data,
finalize the destination into a standalone rollback-mode image, validate
integrity, and attest the actual capture cutoff and retention coverage.
A live database file copy cannot replace that protocol. The Rust consumer
does not acquire or open a live database. No raw snapshot leaves custody.

The deployment decision still needs the actual service and source
identifiers, proof of the service's historical scope and backup inventory,
an independently authenticated custody issuer, and a private egress route
for only the aggregate. If the official backup owner cannot attest those
facts, leave the job unregistered. A person running a shell command or
exporting a file is not part of this integration.

## Exact authorization

Owner approval must identify one job, the authorized backup reference and
manifest, the half-open UTC interval, the isolated Linux runner and its
unprivileged UID, the pinned Rust artifact revision and digest, a validity
window, resource limits and an approved private output destination.
Authorize registration and a first run separately. The custody service
must bind the same facts to its job receipt and prevent reuse of a job
reference with changed inputs. It alone installs or revokes the local
root-custodied grant. Neither the requester nor the analyzer writes it.

The analyzer runs without network access, gateway credentials, access to
the live database, or permission to inspect unrelated backups. Give it
read-only access to the one manifest and immutable snapshot, and write
access only to its dedicated private destination. The launcher verifies
the packaged artifact before execution. Bind the finalized snapshot into
a read-only mount with a stable protected path, inode and ancestors and
no writable aliases for the lifetime of the operation. A local read-only
mount check cannot prove immutability from other mount namespaces or
authenticate the upstream source.

The protected launcher exposes only the dedicated approved-job binary and
invokes it directly with the one approved grant path. The dedicated binary
accepts just that mode. Generic audit and operator custody modes are
available in a separate artifact for offline maintenance.

    gway-node-exec-approved-audit --approved-job ABSOLUTE_CUSTODY_GRANT

The version 1 grant is compact sorted-key JSON with an optional final
newline, read under the same canonical root-owner checks as the custody
manifest. It contains exactly the following fields.

| Field | Meaning |
| --- | --- |
| version, purpose | 1, node_exec_multiple_demand |
| job_ref, runner_uid | Opaque 32 lowercase hex digits and a nonroot numeric Linux UID |
| artifact_commit, artifact_sha256 | 40 lowercase hex digits and the approved executable SHA-256 |
| manifest, manifest_sha256 | Canonical absolute custody manifest path and digest of its exact bytes |
| snapshot, destination | Fixed absolute paths of the protected snapshot and private output directory |
| start_utc, end_utc_exclusive | UTC calendar dates, interval at most 62 days |
| not_before_utc, expires_utc | RFC 3339 UTC timestamps, expiry exclusive |

The consumer rejects additional arguments and grant fields. It checks the
effective UID, active validity interval, executable digest, exact manifest
digest and the source mount. It rechecks the grant bytes, time and mount before each scan page and
after synchronizing staging, immediately before its atomic rename. An
expiry or revocation observed at those checks blocks publication. A
distributed revocation that must serialize against the final rename
requires a fence shared with the real custody authority. A consistent finalized image supplies the read-only
audit. The only publishable result is the closed aggregate JSON at the
existing destination, extended with the opaque job reference and artifact
provenance. No command text, arguments, filesystem paths, principal or
snapshot digest appear in it. A retry can reconcile the same output under
the same grant. The custodian must resolve an uncertain publication before
report delivery. Custody keeps the detailed source provenance privately.

Reuse the auditor's 512 MiB input and 100,000-row ceilings and its scan
budget. The launcher additionally enforces the approved process CPU,
memory and wall-clock ceilings, accounting for the pre/post hashing of
the image, and uses a concurrency limit of one per authorized custody slot.
This job has no Reports, Watchtower, Remote Python or node integration.

## Acceptance in a disposable environment

The existing Rust CI matrix runs the local fixtures. They cover UID/time,
artifact and manifest binding, malformed and duplicate grant fields,
writable mounts, expiry before publication, acquisition-free CLI failures,
closure of aggregate fields and publication/retry behavior.

Before a registration decision, exercise a disposable end-to-end launcher
with a synthetic backup and custody issuer. Require a positive root-to-job
handoff with a distinct UID and a truly read-only isolated mount, and a
successful publication using the exact packaged executable. Reject an
invalid issuer, expired or cross-job authorization, changed immutable
manifest, source substitution, missing cutoff coverage, raw export, and
namespace paths with writable aliases. Include a consistent-backup case
with a synthetic rollback journal or WAL and a competing writer, verify
that the finalized backup reflects one snapshot, and fail rather than
emit a misleading aggregate on timeout, incomplete coverage, or
ambiguous downstream publication. Test retries after process exit and
directory-sync failure. Verify the only egress is the approved aggregate.
None of these tests needs a node or historical production SQLite file.


## Disposable hosted acceptance

The opt-in Rust fixture and the dedicated VM workflow exercise a root-owned
custody handoff in a private mount and network namespace. The fixture reads
a synthetic WAL database through a read-only transaction, starts the SQLite
backup and commits a concurrent write through a separate connection. Its
standalone backup contains the pinned pre-write snapshot. The runner UID
can see the read-only mounted copy and its exact grant. Its OS permissions
deny the private source tree, the writable backing alias and other grants.
The launcher fixes the binary and the single grant argument and bounds CPU,
wall time, address space, open files, and output file size.

The fixture measures the installed binary bytes, checks the private JSON
and the unchanged image, and verifies identical retries and conflicting
publication, expired/wrong UID and digest, writable mount, raw-mode and
resource-limit failures. Separate deterministic Rust tests change the
grant or advance the clock during the second scan page and after staging
sync, before rename. These exercise the actual scan and publication gates
with synthetic clock and grant inputs. No raw backup is attached to CI.

The live handoff still requires a trusted service identity and official
registration. The public legacy baseline shows that Watchtower's ordinary
reader uses SQLite read-only mode and query_only; that is evidence about
its interface, not an authorized backup endpoint. Custody must supply the
finalized image through its verified service path, using the acquisition
and authorization record above. The disposable fixture does not create
that upstream right or authorize any historical access.
