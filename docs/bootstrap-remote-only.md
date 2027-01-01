# Rust remote-only bootstrap (#84)

The current Python Watchtower already models profile and implementation as
independent choices (GWay Remote #1361). Its enabled remote-only adapter is
Python; the Rust row is not executable yet. Do not enable or issue a URL
until a reviewed standalone installer exists and the current service can
serve the matching pinned client and package. No substitution of the old
Python script under a Rust label.

The Rust recipe identity is remote-only-rust-v1. It installs Remote only
over existing independently verified connectivity, preserves WireGuard
configuration and other services, and uses the existing enrolled-node
authority. A first isolated 004 trial preserves the enrolled Python route
and older pilot until independently verified recovery. New Rust installation
identity and receipt history are separate; do not copy bearer credentials
or reactivate archived enrollments. No additional application is installed.

B0 provides a bounded strict, versioned package identity and a pure
qualification check over independently supplied laboratory observations.
The fixed fields identify the recipe, Linux architecture, source revision
and verified archive digest. The observation check requires matching
enrollment identity, existing connectivity, exact artifact and isolated
installation/rollback evidence. No caller-supplied executable, shell, URL,
token or arbitrary installer policy is accepted. Passing this check is
NOT admission or a grant to execute. No network/installer is invoked.

B1 will connect the fixed package/installer lifecycle to the approved
temporary owner route, package provenance and read-back evidence; ensure
the Rust agent works without Python Remote runtime dependency. B2 will
integrate a versioned client/recipe with the existing Watchtower issuance
and receipt contract, retaining disabled issuance until qualification on
a disposable ARM64 matching VM and an independently reviewed rollback.
B3 is a separately approved 004 field test via the real bootstrap URL,
without touching WireGuard or replacing the Python receiver. B4 completes
compatibility and controlled cutover. Never retry a consumed or uncertain
session automatically, and no production rollout is implied by CI.

## B1a: package evidence in the offline lab

Before proceeding to standalone installation, the existing ARM64 reproducible
package test compares independent builds, then reads the exact archived bytes
with `tests/accreditation/remote_only_package.py`. The bounded reader checks the
reviewed digest, closed member inventory and metadata, pinned commit, and ELF
architecture. It emits B0-compatible manifest JSON, not installation or
qualification authority; no extraction, subprocess, network, service, or node
operation occurs in the reader. The second build is a CI fixture oracle, not
external production provenance. Synthetic tests cover wrong revision/hash,
architecture, missing, duplicate or unexpected members, incorrect mode, and
trailing/truncated content.

Still required: an independently reviewed standalone installation lifecycle
with a disposable guest proof, verified custody, recovery and existing
connectivity preservation. Do not use the pilot package as a live Rust
remote-only installer or enable issuance based on this evidence.

## B1b: native self-deployment stage

Remote Rust owns its committed `deploy.sh`; CI prepares reviewed controller
wheels and the exact package. This increment accepts only `lab` on the
launcher and runs the actual native Ansible play in a disposable private
root, with no installed Ansibler CLI, Python Remote, network or Git metadata
at runtime. The owner-independent archive evidence is checked before staging,
and each staged file's digest and mode, repeated-stage result and an untouched
prior receiver fixture are independently compared. No listener, provider, host
service, or real ledger is opened. The stage is not activation accreditation.
The next increment requires actual isolated service/ledger lifecycle, durable
receipt, verified recovery and unchanged existing connectivity.

The shared controller bootstrap is vendored byte-for-byte from the reviewed
Ansibler source commit specified by `.ansibler-revision` (maintained controller lock and native profiles). It prefers a compatible installed Ansible
core with supported Python and working native CLI imports, without requiring
identical OS-managed dependency versions or modifying the system.
If absent or incompatible, it creates the same temporary offline controller
and emits one local journal warning recommending a compatible installed
Ansible, with reason and exact required profile; no warning on reuse. CI exercises both choices.

## B1c1: real provider module and ledger evidence

The isolated A5 fixture retains its original compatibility and typed-binding
tests. A separate run uses Remote's own bundled Galaxy collection
`gway.remote.provider_register`, verifies installed module bytes, and
executes the module against the actual built Rust owner CLI and a synthetic
legacy SQLite ledger. It exercises migration, check mode read-only behavior,
register, exact retry, a killed owner after registration, independent
readback on restart, republishing the previous synthetic provider as a new
generation, and withdrawal. No provider is invoked; the fake executable is
inert and all identity and receipt data are synthetic. No external network,
node service or host installation occurs. The subsequent B1c service
lifecycle, recovery and connectivity fixture remains required. The static
typed binding for the new FQCN is separate from this runtime proof.

## B1c2: packaged broker lifecycle in a disconnected guest

A separate guest accreditation job consumes the exact archive and controller
bundle already exercised in B1b, validates its manifest again and starts only
the packaged broker with the unchanged systemd confinement. Both native
activation and scoped rollback are restricted to the fixed guest marker;
`deploy.sh lab` remains unprivileged and production activation remains
unimplemented. No SSH unit, remote request, real enrollment, provider
invocation or external NIC is present. The guest tests first installation,
repeat, stop/start, SIGKILL, two distinct boots, retained SQLite identity and
integrity and scoped rollback. An independent loopback HTTP fixture and its
unit digest must remain healthy and unchanged throughout activation/recovery
and on the next boot. This proves only the broker package boundary and
synthetic continuity, not actual field connectivity or production
qualification. B1c1's separate provider-owned SQLite proof remains distinct;
final integration with a real typed binding and rollout contract is pending.

## Parallel CI accreditation

The PR-native stage and offline ledger checks now share a single verified
Ubuntu Noble amd64 root template. Its preparation runs independently of
both Rust package jobs; the exact tested revision, package inventory,
kernel and compressed archive are recorded with SHA-256. Each accreditation
materializes its own new root and disk from the identical unbooted template,
verifies the inventory and empty machine identity, and injects only its
own fixtures. The original three ledger boots and two broker boots,
isolated network and rollback assertions are unchanged. The old standalone
ledger workflow remains available by manual dispatch, without duplicating
each pull request. Both previous PR job names remain fail-closed.

On ARM64 the ordinary tests and workspace release build run independently
of the two clean, uncached package builds, now on separate hosted ARM64
runners. Their exact archives and digests must match before the existing
broker and quality installer tests run. The original `test (linux-arm64)`
check gates all shards and publishes the original verified artifact only
after all succeed. No tests are removed or converted to advisory checks.

The full offline controller bundle and both historical/owned provider consumer fixtures are revalidated against the same maintained, pinned controller. Existing production and pilot activation remain separate.


## B1d: shared autonomous launcher and measured controller evidence

The single source pin now references the Ansibler revision validated by the
Arthexis production migration. The controller helpers are exact vendored
bytes, including native installed-controller compatibility and source/core
selection. The existing two staged runs each retain the selected controller,
package revision/digest, effective local UID and no-op verification in their
existing CI output. Both the installed and offline-fallback routes are checked
by the existing workflow, without adding another CI job.

The disconnected service fixture also invokes the committed `deploy.sh
lab-broker` directly, instead of a second controller bootstrap script. This
mode requires the same synthetic guest marker, canonical fixture path, root
only inside that guest, and no network interface other than loopback. The
actual Ansible service and rollback plays remain unchanged. The two-boot
fixture records the exact selected controller and effective local installer
UID in its existing durable synthetic receipt. No SSH listener, real node
identity or field deployment is added.

The temporary quality-deploy route on 004 is unchanged. Its host-specific
legacy installer is not a production Ansible contract. B2 issuance and an
actual remote-only admission remain disabled, pending the separately
reviewed local installation/rollback qualification and explicit pilot
approval. No live node or Watchtower changes are implied by this increment.
