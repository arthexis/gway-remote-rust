# Close admission and recover receipts after a restart

This supplements [the observed legacy baseline](observed-legacy-baseline.md).
It specifies the coverage proof and a receipt-only startup. The executable
fixture consumes synthetic, already-authenticated evidence.

## Coverage at the fence

Record the complete route inventory under the existing admission authority
before observing the candidate. Give each enabled route an independently
attested final ordinal for the installation's admission interval, including
an explicit zero for an empty route. Preserve exports from the route owners
or a previously retained authoritative census. Each export must cover its
entire assigned interval in order. A per-lane retry that found a prior claim
is not another admission. A missing lane, gap, extra position, duplicate
request ID, unresolved work or unproven beginning of the interval blocks
enrollment. An empty candidate ledger cannot demonstrate an empty history.

The fixture uses one-based contiguous ordinals with an independently sealed
high-water mark for each route. An adapter whose native source uses opaque
cursors needs an equally strong proof of interval completeness. Assigning
ordinals to rows read from the candidate cannot supply that proof. The
closed manifest and independent exports are included in the exact approval
bound to the observed ledger snapshot and fence. A different census requires
a new proposal, even if its terminal rows happen to be identical.

## Closed until rechecked in this startup

The future receiver starts closed on every process start, including a process
restart on the same kernel boot. The verified receipt-only decision can open
a read path only after the receiver reattests the current startup, fence,
snapshot, original binding and approval. An old process's receipt permit
does not survive restart. On recheck failure the process clears its receipt
permit before reporting the failure. A previously approved receipt view
remains evidence for maintenance. It conveys no startup authority by itself.

The original admission route must stay fenced throughout receipt-only serving. Before accepting
any live lookup, the serving adapter must hold or revalidate that fence.
Loss of the fence or snapshot identity closes the gate. These lifetime
checks require integration coverage. The fixture rechecks on startup or
when explicitly asked, using synthetic evidence.

The reopened route lets a verified principal query only a previously observed
receipt for that principal and node. Admission and cancellation stay closed
in receipt-only mode. This includes retries carrying a known ID and traffic
carrying an unknown ID. Missing evidence produces no result or new claim.
A request left uncertain blocks the census from being accepted. Receipt
lookup preserves the independently observed terminal state and exit
evidence for known completed requests.

Run the synthetic model with
`python3 -B tests/pilot-legacy-restart-model.py`. A deployment change still
needs independent source acquisition, a maintained admission fence, a
protected decision record and a real startup hook that defaults to closed.
The model cannot establish a historical ledger ID, reopen a real endpoint,
or declare the current pilot recovered.
