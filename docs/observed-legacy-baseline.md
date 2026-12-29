# Establish an observed baseline for a legacy node ledger

This design applies when a legacy node has an earlier deployment and
receipts, but its historical deployment evidence never recorded a durable
ledger ID. A protected receipt or backup that already establishes that ID
continues to use the existing recovery path. A newly inspected ledger can
establish a baseline for a future cutover when its evidence satisfies the
requirements below. The resulting baseline describes the ledger now under
custody. It makes no claim about its identity at the original deployment.

## Independent evidence

Collect these inputs through the existing authorized operator route, before
any change to the candidate or to admission.

| Input | Required comparison |
| --- | --- |
| Installed deployment | Match the earlier, independently retained deployment result against the current node binding, deployment declaration, artifact revision and approved package, runner and unit digests. The earlier result must identify the installation. Validate required ancillary digests against the protected artifacts or receipts that recorded them at the time. Current local metadata can corroborate these facts. |
| SSH identity | Recheck the enrolled node and host-key fingerprint against the caller's previously retained authorized pin. A fingerprint collected during the new observation cannot establish enrollment on its own. Keep credentials and key material out of the baseline. |
| Receipt census | Require a prior authoritative admission and result inventory for the fenced scope, such as a protected transcript from the sole authorized synthetic client. Establish that it covers every legacy request ID in scope and all of its admission routes. Record the originating evidence, node, principal, request ID, terminal outcome and independently observed exit code, including its absence. Preserve existing versioned request-binding digests when the independent source recorded them. |
| Candidate snapshot | Use an exclusive maintenance boundary to freeze legacy admission, drain or identify existing live work, and exclusively observe a consistent snapshot. Compare its node binding and its complete receipt set against the independent inputs. Record the observed ledger ID and snapshot SHA-256 separately from the historical evidence. |

A deployment result without a ledger ID can establish the installation.
It cannot fill the identity field of a historical receipt or backup.
Matching counts, timestamps, status labels and identifiers from two
queries of the same candidate are corroboration. Provenance and completeness
of independent inputs need to be verified by the authority that already
owns admission. This design introduces no additional grant.

### Initial legacy-pilot assessment

The deployment declaration, pinned installer and package, service artifacts
and prior enrollment can be checked separately from the candidate ledger.
The observed pilot ledger has three terminal records, covering success,
cancellation and deadline expiry. The current disk and later read-only
snapshots or queries of that disk do not constitute the prior independent
receipt census. The three shapes are used as synthetic test cases here.
This fallback remains closed for that pilot until the historical facts and
scope of the admissions can be independently established and the new
baseline explicitly authorized.

## Record and verify a new baseline

1. Hold the maintenance fence until all allowed legacy routes stop
   admitting requests. Prove existing workers and process groups drained,
   then stop the legacy broker before reading its ID and snapshot hash.
   An unresolved dispatch is a reason to stop and retain its evidence.
   Read the candidate with the bounded, read-only, exclusive SQLite
   maintenance workflow. Refuse a hot journal, an inconsistent snapshot,
   identity drift, or an incomplete inventory.
2. Compare the authoritative admission and receipt census to the candidate
   by canonical ID and owner. Reject duplicates in either source, missing
   or extra IDs, discrepant outcome or exit-code evidence, stale enrollment,
   and a mismatch in the pinned artifacts. Keep all original payloads in
   their existing private custody.
3. Prepare a protected proposal labeled `observed_legacy_v1`. Bind it to
   the authorized node, artifact and key pins, evidence identifiers, receipt
   census digest, maintenance fence and the observed ledger ID and snapshot
   digest. Obtain an explicit owner decision accepting this exact proposal
   under the existing authorization route. Preserve the proposal and decision
   separately from the earlier immutable activation receipt and existing
   ledger. Approval of an IP, package or other maintenance task is separate.
4. Verify the same fence and snapshot again before recording or using the
   proposal. Any change invalidates acceptance of that proposal. A
   `observed_legacy_v1` record is a new baseline type. It is never passed
   as historical installation evidence to the current recovery command.
5. Any later recovery starts in receipt-only mode under the same original
   authority. A known ID can return only its verified receipt to its owner.
   Unknown IDs have no historical receipt. Submission stays closed in
   this mode, including retries of known or uncertain IDs. Enable new
   admission only through a separate, tested cutover that proves it cannot
   replay legacy IDs or infer results for uncertain work.

The baseline limits what later attestations may claim. It records what was
actually observed and independently cross-checked at the decision boundary.
It cannot disambiguate indistinguishable histories for fields outside the
retained evidence or attribute a past execution from the current bytes alone.

## Separate migration and rollback

A future, separately reviewed migration can stage the observed committed
history offline under the maintenance fence. Preserve the original database
and its receipts in their existing private custody, and make any import
choice explicit. Before opening a new writer, verify the staged ledger's
receipt graph and original ownership, including a durable exclusion of all
historical IDs from fresh execution across the cutover. A stale request
must resolve under its original receipt authority, including when no
terminal answer is available.

Use the existing single-writer and retained-artifact rollback contract.
Before publication, rollback leaves the original ledger as the authority.
Once new receipts exist, preserve them and reconcile the writer transition
before any reversal. Neither copying a previous database over later
receipts nor reenacting a legacy request counts as reconciliation. No
migration, production entry point, network action or evidence registration
is included in this proposal.

The offline model in `tests/pilot-legacy-baseline-model.py` exercises the
decision boundary with synthetic evidence. Run it with
`python3 -B tests/pilot-legacy-baseline-model.py`. Authenticated source
acquisition, safe SQLite snapshotting and real cutover plumbing remain
separate implementation work.

A serving adapter must derive receipt-only access from the verified
transition and reestablish that access after restart. A proposal alone
must never open a result route. Test every existing ingress for closed
submission, including retries of known IDs, and verify that rejected calls
create neither a reservation nor a dispatch.
