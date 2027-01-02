# A5 offline consumer rehearsal

The PR-only job builds the current Remote Rust CLI and a test-only ledger seed from
the checked out source. It pins Ansibler at
the revision in `.ansibler-revision`. The container runs with networking
disabled. The image owner holds the artifact directory and switches aliases
between stages. A separate unprivileged owner runs local Ansible and the
ledger writer. No provider is invoked. The two inert files are only hashed.

The CLI regenerates consumer-v1 for remote_rust. The launcher remains
unchanged and does not deploy this project. The adapted declaration and
tasks exercise the real local operations independently under the fixture's
exclusive ownership. The static check of the adapted tree **must refuse**
phase approval (PHASE002 and PHASE003). Neither the R9 registration effect
nor the conditional CLI migration is yet in the trusted phase catalog.
This negative test does not authorize a deployment. It checks exact rule
and source locations. See [phase contracts](phase-contracts.md) for the
missing typed operations and acceptance criteria.

1. Create a fresh catalog at 14 and separately seed a native 11 writer
   at its permanent path with a completed synthetic request and output.
2. Retain a closed standalone image and independent identity and digest.
   Run the owner's explicit 11 to 14 upgrade under its exclusive lease.
   Generic SQLite DDL cannot substitute for Remote's schema and identity
   checks. Inspect only read-only standalone images and compare rows.
3. Register A via the installed ansibler.gway collection, then update to B.
   Interrupt the local controller after the module returns and before the
   durable completion receipt. A new process refuses a second reservation
   and checks the pinned artifact evidence, status, generation, canonical
   digest, backup and preserved ledger data without resending registration.
4. Return to A by explicitly registering the previous artifact as generation
   three. Preserve the upgraded database and all newer history. Never restore
   the old ledger over later writes.

This is a single-use lab with cooperative ownership and a retained filesystem.
Unknown outcomes stop the rehearsal. There is no automatic repair. This
does not test a lost response inside the Rust transaction, power loss or
multi-host concurrency. The read-only public status cannot attest private
artifact identity without the retained owner evidence and stationary alias.

## Remaining work under #66

The synthetic 11 image is not a verified deployed release. Require signed
or otherwise authenticated package provenance, authority profile, real
service and timer fencing, matched backup and package restoration before
new writes, durable reboot reconciliation, and forward repair after writes.
Integrate the A4b controller with an approved adapter and phase contracts
before a real cut. This lab excludes provider invocation, forwarding and
all rollout or pilot actions.

The Remote-owned collection also exercises the expanded bounded schema using
the inert example artifact and a synthetic read-only metadata declaration.
Each recovered generation must return the exact tool schema and annotations
through the local catalog readback, without modifying the SQLite image;
withdrawal must remove the active declaration while preserving history.
The real provider and external services are never invoked.

The same offline container checks the exact merged LCD Sound and Repo
metadata exporters from the two workflow pins. It binds their declarations
to the inert lab artifact, checks tool and scope counts, and runs the
Remote-owned collection only in Ansible check mode. No product executable
or service is launched, no product provider is registered, and the catalog
and ledger digest must remain unchanged. This validates the planned consumer
interface before any actual product publication changes.
