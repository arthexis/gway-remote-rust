"""Offline fixtures for independent admission coverage and a cold receipt gate."""

import hashlib
import json
from dataclasses import asdict, dataclass, replace
from pathlib import Path
import runpy
import unittest


baseline = runpy.run_path(str(Path(__file__).with_name("pilot-legacy-baseline-model.py")))
Binding = baseline["Binding"]
Decision = baseline["Decision"]
Observation = baseline["Observation"]
PriorEvidence = baseline["PriorEvidence"]
Receipt = baseline["Receipt"]
require = baseline["require"]


@dataclass(frozen=True)
class LaneLimit:
    lane: str
    last_admission: int


@dataclass(frozen=True)
class LaneExport:
    lane: str
    source_ref: str
    entries: tuple[tuple[int, Receipt], ...]


@dataclass(frozen=True)
class ClosedCensus:
    manifest_ref: str
    fence: str
    retained_at: int
    limits: tuple[LaneLimit, ...]
    exports: tuple[LaneExport, ...]


def proposal_from_census(census, evidence, observation):
    """Compare separate, already authenticated fence and lane records."""
    require(census.manifest_ref and observation.source_ref != census.manifest_ref
            and census.fence == observation.fence
            and census.retained_at < observation.observed_at,
            "the admission census does not identify this frozen scope")
    limits = {limit.lane: limit.last_admission for limit in census.limits}
    exports = {export.lane: export for export in census.exports}
    require(limits and len(limits) == len(census.limits)
            and len(exports) == len(census.exports) and set(limits) == set(exports),
            "the admission lane inventory does not match the fence")

    receipts = []
    witnesses = set()
    for lane, terminal in limits.items():
        export = exports[lane]
        require(export.source_ref
                and export.source_ref not in {observation.source_ref, census.manifest_ref}
                and export.source_ref not in witnesses,
                "an admission lane lacks an independent export")
        witnesses.add(export.source_ref)
        require(lane and type(terminal) is int and terminal >= 0
                and len(export.entries) == terminal,
                "the admission range is incomplete")
        for expected, (position, receipt) in enumerate(export.entries, start=1):
            require(type(position) is int and position == expected,
                    "the admission export has a missing or repeated position")
            receipts.append(receipt)

    # Include the admitted range itself in the approval, alongside the
    # snapshot and original independently verified installation binding.
    canonical = replace(census, limits=tuple(sorted(census.limits, key=lambda row: row.lane)),
                        exports=tuple(sorted(census.exports, key=lambda row: row.lane)))
    encoded = json.dumps(asdict(canonical), sort_keys=True, separators=(",", ":")).encode("ascii")
    census_ref = "closed-census-sha256:" + hashlib.sha256(encoded).hexdigest()
    verified = replace(evidence, census_ref=census_ref, receipts=tuple(receipts),
                       retained_at=census.retained_at, full_census=True)
    return baseline["propose"](verified, observation)


@dataclass(frozen=True)
class StartProof:
    boot_id: str
    start_id: str
    snapshot: Observation


class ReceiptOnlyStart:
    """An inert test process. Each process start has a fresh, closed gate."""

    def __init__(self, boot_id, start_id):
        require(boot_id and start_id, "missing runtime identity")
        self._boot = boot_id
        self._start = start_id
        self._permit = None
        self._proposal = None

    def reopen(self, proof, proposal, decision):
        # A failed recheck closes a previously opened receipt gate, too.
        self._permit = self._proposal = None
        require(proof.boot_id == self._boot and proof.start_id == self._start,
                "a fresh observation from this startup is required")
        baseline["recheck"](proposal, decision, proof.snapshot)
        self._proposal = proposal
        self._permit = object()
        return self._permit

    def query(self, permit, node, principal, operation, request_id):
        require(self._permit is not None and self._permit is permit,
                "the receipt gate is closed for this startup")
        require(node == self._proposal.observation.binding.node,
                "the caller is outside the observed node")
        return baseline["historical_receipt"](self._proposal, operation, request_id, principal)


class ReconciliationRestart(unittest.TestCase):
    def setUp(self):
        self.node = "gway-987654321"
        self.owner = "synthetic-owner"
        binding = Binding(self.node, "1" * 64, "2" * 64, "3" * 40, "4" * 64, "5" * 64)
        self.ok = Receipt("1" * 32, self.owner, self.node, "legacy_v1", "succeeded", 0)
        cancel = replace(self.ok, request_id="2" * 32, state="cancelled", exit_code=None)
        timeout = replace(self.ok, request_id="3" * 32, state="timed_out", exit_code=None)
        self.evidence = PriorEvidence("original-deployment", "original-client-pin", "",
                                      binding, (), 0, False)
        self.observed = Observation("offline-snapshot", binding, "6" * 32, "7" * 64,
                                    (self.ok, cancel, timeout), "fence-1",
                                    True, True, True, True, 200)
        self.census = ClosedCensus("closed-admission-manifest", "fence-1", 100,
                                   (LaneLimit("operator", 2), LaneLimit("maintenance", 1),
                                    LaneLimit("disabled-at-fence", 0)),
                                   (LaneExport("operator", "operator-journal", ((1, self.ok), (2, cancel))),
                                    LaneExport("maintenance", "maintenance-journal", ((1, timeout),)),
                                    LaneExport("disabled-at-fence", "empty-lane-journal", ())))
        self.proposal = self.propose(self.census)
        self.decision = Decision(baseline["CLASSIFICATION"],
                                 baseline["proposal_digest"](self.proposal), 201)

    def propose(self, census):
        return proposal_from_census(census, self.evidence, self.observed)

    def test_require_every_fenced_lane_even_when_empty(self):
        for absent in (0, 2):
            reduced = self.census.exports[:absent] + self.census.exports[absent + 1:]
            with self.subTest(absent=absent), self.assertRaisesRegex(ValueError, "lane inventory"):
                self.propose(replace(self.census, exports=reduced))

    def test_equal_count_does_not_cover_a_gap_or_duplicate_ordinal(self):
        lane = self.census.exports[0]
        for ordinal in (1, 3):
            invalid = replace(lane, entries=(lane.entries[0], (ordinal, lane.entries[1][1])))
            with self.subTest(ordinal=ordinal), self.assertRaisesRegex(ValueError, "position"):
                self.propose(replace(self.census, exports=(invalid,) + self.census.exports[1:]))

    def test_snapshot_cannot_supply_a_missing_prior_export(self):
        lane = replace(self.census.exports[0], source_ref=self.observed.source_ref)
        with self.assertRaisesRegex(ValueError, "independent export"):
            self.propose(replace(self.census, exports=(lane,) + self.census.exports[1:]))

    def test_uncertain_admission_and_cross_lane_duplicate_are_rejected(self):
        lane = self.census.exports[1]
        for receipt in (replace(lane.entries[0][1], state="dispatching"), self.ok):
            invalid = replace(lane, entries=((1, receipt),))
            exports = (self.census.exports[0], invalid, self.census.exports[2])
            with self.subTest(receipt=receipt), self.assertRaises(ValueError):
                self.propose(replace(self.census, exports=exports))

    def test_same_receipts_under_a_new_census_cannot_use_the_old_approval(self):
        proposal = self.propose(replace(self.census, manifest_ref="other-fence-record"))
        self.assertEqual(proposal.observation, self.proposal.observation)
        start = ReceiptOnlyStart("boot-a", "start-a")
        with self.assertRaisesRegex(ValueError, "decision"):
            start.reopen(self.proof("boot-a", "start-a"), proposal, self.decision)

    def proof(self, boot, start):
        return StartProof(boot, start, replace(self.observed, observed_at=202))

    def test_os_reboot_and_same_boot_restart_both_start_closed(self):
        old = ReceiptOnlyStart("boot-a", "start-a")
        permit = old.reopen(self.proof("boot-a", "start-a"), self.proposal, self.decision)
        for boot in ("boot-a", "boot-b"):
            with self.subTest(boot=boot):
                restarted = ReceiptOnlyStart(boot, "start-b")
                with self.assertRaisesRegex(ValueError, "closed"):
                    restarted.query(permit, self.node, self.owner, "result", self.ok.request_id)
                with self.assertRaisesRegex(ValueError, "fresh observation"):
                    restarted.reopen(self.proof("boot-a", "start-a"), self.proposal, self.decision)
                current = restarted.reopen(self.proof(boot, "start-b"), self.proposal, self.decision)
                self.assertEqual(
                    restarted.query(current, self.node, self.owner, "result", self.ok.request_id), self.ok
                )

    def test_read_only_recovery_cannot_dispatch_an_unknown_or_known_id(self):
        start = ReceiptOnlyStart("boot-b", "start-b")
        permit = start.reopen(self.proof("boot-b", "start-b"), self.proposal, self.decision)
        for operation in ("submit", "cancel"):
            for request_id in (self.ok.request_id, "9" * 32):
                with self.subTest(operation=operation, request_id=request_id):
                    with self.assertRaisesRegex(ValueError, "admission is closed"):
                        start.query(permit, self.node, self.owner, operation, request_id)
        for request_id, owner in (("9" * 32, self.owner), (self.ok.request_id, "different-owner")):
            with self.subTest(request_id=request_id, owner=owner):
                with self.assertRaisesRegex(ValueError, "no observed receipt"):
                    start.query(permit, self.node, owner, "result", request_id)
        with self.assertRaisesRegex(ValueError, "outside"):
            start.query(permit, "gway-1", self.owner, "result", self.ok.request_id)

    def test_failed_recheck_clears_an_existing_receipt_permit(self):
        start = ReceiptOnlyStart("boot-b", "start-b")
        proof = self.proof("boot-b", "start-b")
        permit = start.reopen(proof, self.proposal, self.decision)
        changed = replace(proof, snapshot=replace(proof.snapshot, ledger_id="8" * 32))
        with self.assertRaisesRegex(ValueError, "candidate"):
            start.reopen(changed, self.proposal, self.decision)
        with self.assertRaisesRegex(ValueError, "closed"):
            start.query(permit, self.node, self.owner, "result", self.ok.request_id)


if __name__ == "__main__":
    unittest.main()
