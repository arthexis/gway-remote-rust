"""Offline acceptance model. Inputs stand in for already authenticated evidence."""
import hashlib
import json
import re
import unittest
from dataclasses import asdict, dataclass, replace


TERMINAL = {"succeeded", "failed", "cancelled", "timed_out", "expired"}
CLASSIFICATION = "observed_legacy_v1"


@dataclass(frozen=True)
class Binding:
    node: str
    host_key: str
    declaration: str
    revision: str
    artifact: str
    runner: str


@dataclass(frozen=True, order=True)
class Receipt:
    request_id: str
    principal: str
    node: str
    kind: str
    state: str
    exit_code: int | None


@dataclass(frozen=True)
class PriorEvidence:
    deployment_ref: str
    enrollment_ref: str
    census_ref: str
    binding: Binding
    receipts: tuple[Receipt, ...]
    retained_at: int
    full_census: bool


@dataclass(frozen=True)
class Observation:
    source_ref: str
    binding: Binding
    ledger_id: str
    snapshot_sha256: str
    receipts: tuple[Receipt, ...]
    fence: str
    fenced: bool
    drained: bool
    broker_stopped: bool
    stable_snapshot: bool
    observed_at: int


@dataclass(frozen=True)
class Proposal:
    classification: str
    evidence_refs: tuple[str, ...]
    observation: Observation


@dataclass(frozen=True)
class Decision:
    classification: str
    proposal_sha256: str
    accepted_at: int


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def receipt_census(receipts, node):
    identifiers = set()
    for receipt in receipts:
        require(re.fullmatch(r"[0-9a-f]{32}", receipt.request_id) is not None,
                "noncanonical request ID")
        require(receipt.request_id not in identifiers, "duplicate admission")
        identifiers.add(receipt.request_id)
        require(receipt.node == node and receipt.principal and receipt.kind,
                "unbound receipt")
        require(receipt.state in TERMINAL, "unresolved request")
        require(receipt.exit_code is None
                or type(receipt.exit_code) is int and -(2 ** 31) <= receipt.exit_code < 2 ** 31,
                "invalid exit evidence")
        require(receipt.state != "succeeded" or receipt.exit_code == 0,
                "successful receipt requires observed exit zero")
    return tuple(sorted(receipts, key=lambda row: row.request_id))


def check_snapshot(observation):
    require(observation.fence and observation.fenced and observation.drained
            and observation.broker_stopped,
            "legacy admission or work is live")
    require(observation.stable_snapshot, "unverified snapshot")
    require(re.fullmatch(r"[0-9a-f]{32}", observation.ledger_id) is not None,
            "invalid observed ledger ID")
    require(re.fullmatch(r"[0-9a-f]{64}", observation.snapshot_sha256) is not None,
            "invalid snapshot digest")
    return replace(observation, receipts=receipt_census(observation.receipts, observation.binding.node))


def propose(evidence, observation):
    # The collector must establish origin independently. These fixture
    # references test separation, not the authenticity of a source.
    refs = (evidence.deployment_ref, evidence.enrollment_ref, evidence.census_ref)
    require(all(refs) and observation.source_ref and observation.source_ref not in refs
            and evidence.retained_at < observation.observed_at
            and evidence.full_census, "independent evidence is incomplete")
    require(evidence.binding == observation.binding, "installation or enrollment changed")
    verified = check_snapshot(observation)
    require(receipt_census(evidence.receipts, evidence.binding.node) == verified.receipts,
            "historical receipt facts differ")
    return Proposal(CLASSIFICATION, refs, verified)


def proposal_digest(proposal):
    encoded = json.dumps(asdict(proposal), sort_keys=True, separators=(",", ":")).encode("ascii")
    return hashlib.sha256(encoded).hexdigest()


def recheck(proposal, decision, observation):
    """Gate a test-only transition. No receipt, approval or artifact is written."""
    require(decision is not None and proposal.classification == decision.classification == CLASSIFICATION
            and proposal_digest(proposal) == decision.proposal_sha256
            and proposal.observation.observed_at <= decision.accepted_at <= observation.observed_at,
            "decision does not cover this observed baseline")
    current = check_snapshot(observation)
    require(replace(current, observed_at=proposal.observation.observed_at)
            == proposal.observation, "candidate or maintenance fence changed")


def historical_receipt(proposal, operation, request_id, principal):
    """Model the future receipt-only recovery gate, after recheck."""
    require(operation == "result", "legacy admission is closed")
    for receipt in proposal.observation.receipts:
        if receipt.request_id == request_id and receipt.principal == principal:
            return receipt
    raise ValueError("no observed receipt for the caller")


class ObservedBaseline(unittest.TestCase):
    def setUp(self):
        node = "gway-987654321"
        binding = Binding(node, "1" * 64, "2" * 64, "3" * 40, "4" * 64, "5" * 64)
        self.receipts = (
            Receipt("1" * 32, "synthetic-owner", node, "legacy_v1", "succeeded", 0),
            Receipt("2" * 32, "synthetic-owner", node, "legacy_v1", "cancelled", None),
            Receipt("3" * 32, "synthetic-owner", node, "legacy_v1", "timed_out", None),
        )
        self.prior = PriorEvidence("deployment-log", "ssh-client-pin", "admission-and-result-log",
                                   binding, self.receipts, 100, True)
        self.observed = Observation("offline-copy", binding, "6" * 32, "7" * 64,
                                    self.receipts[::-1], "exclusive-fence-1",
                                    True, True, True, True, 200)

    def decision(self, proposal):
        return Decision(CLASSIFICATION, proposal_digest(proposal), 201)

    def test_separate_evidence_accepts_an_observed_baseline_only(self):
        proposed = propose(self.prior, self.observed)
        self.assertEqual(proposed.classification, CLASSIFICATION)
        self.assertEqual(proposed.observation.receipts, self.receipts)
        recheck(proposed, self.decision(proposed), replace(self.observed, observed_at=202))
        historical = replace(self.decision(proposed), classification="historical_installation")
        with self.assertRaisesRegex(ValueError, "decision"):
            recheck(proposed, historical, replace(self.observed, observed_at=202))

    def test_missing_or_same_source_census_does_not_establish_continuity(self):
        for evidence in (replace(self.prior, full_census=False),
                         replace(self.prior, census_ref=self.observed.source_ref),
                         replace(self.prior, retained_at=self.observed.observed_at)):
            with self.subTest(evidence=evidence), self.assertRaisesRegex(ValueError, "independent"):
                propose(evidence, self.observed)

    def test_census_is_exact_and_receipt_outcome_is_independent_of_exit_code(self):
        first, second, third = self.receipts
        variants = [
            (first, third),
            (first, second, third, replace(first, request_id="4" * 32)),
            (first, second, second, third),
            (first, replace(second, principal="other-owner"), third),
            (first, replace(second, exit_code=0), third),
            (first, third, replace(second, state="timed_out")),
            (first, replace(second, state="dispatching"), third),
        ]
        for rows in variants:
            with self.subTest(receipts=rows), self.assertRaises(ValueError):
                propose(self.prior, replace(self.observed, receipts=rows))

    def test_artifact_change_and_unauthenticated_pin_are_rejected(self):
        for changes in ({"artifact": "8" * 64}, {"runner": "9" * 64}, {"host_key": "0" * 64},
                        {"node": "gway-987654322"}, {"declaration": "f" * 64}):
            with self.subTest(changes=changes), self.assertRaisesRegex(ValueError, "installation"):
                propose(self.prior, replace(self.observed, binding=replace(self.observed.binding, **changes)))

    def test_live_work_or_an_unstable_view_stops_enrollment(self):
        for changes in ({"fenced": False}, {"drained": False}, {"broker_stopped": False},
                        {"stable_snapshot": False}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                propose(self.prior, replace(self.observed, **changes))

    def test_receipt_only_gate_never_submits_known_or_unknown_requests(self):
        proposed = propose(self.prior, self.observed)
        recheck(proposed, self.decision(proposed), replace(self.observed, observed_at=202))
        known = self.receipts[0]
        owner = known.principal
        self.assertEqual(historical_receipt(proposed, "result", known.request_id, owner), known)
        for request_id in (known.request_id, "9" * 32):
            with self.assertRaisesRegex(ValueError, "admission is closed"):
                historical_receipt(proposed, "submit", request_id, owner)
        for request_id, principal in ((known.request_id, "other-owner"), ("9" * 32, owner)):
            with self.assertRaisesRegex(ValueError, "no observed receipt"):
                historical_receipt(proposed, "result", request_id, principal)

    def test_absent_or_different_approval_keeps_admission_closed(self):
        proposed = propose(self.prior, self.observed)
        current = replace(self.observed, observed_at=202)
        for decision in (None, replace(self.decision(proposed), proposal_sha256="0" * 64)):
            with self.subTest(decision=decision), self.assertRaisesRegex(ValueError, "decision"):
                recheck(proposed, decision, current)

    def test_reopen_cannot_reuse_a_decision_for_a_different_snapshot_or_fence(self):
        proposed = propose(self.prior, self.observed)
        accepted = self.decision(proposed)
        for changes in ({"ledger_id": "a" * 32}, {"snapshot_sha256": "b" * 64},
                        {"fence": "exclusive-fence-2"}, {"observed_at": 200}):
            final = replace(replace(self.observed, observed_at=202), **changes)
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                recheck(proposed, accepted, final)


if __name__ == "__main__":
    unittest.main()
