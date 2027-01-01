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
Ansibler source commit a3aac7b. It prefers a compatible installed Ansible
core and its locked active dependency closure, without modifying the system.
If absent or incompatible, it creates the same temporary offline controller
and emits one local journal warning recommending a compatible installed
Ansible; no warning on reuse. CI exercises both choices.
