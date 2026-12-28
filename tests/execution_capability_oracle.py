"""Exercise the pinned capability receiver and gateway with mocked boundaries."""

import json
from pathlib import Path
import time
import unittest
from unittest.mock import Mock, patch

FIXTURE = Path(__file__).resolve().parents[1] / (
    "crates/remote-protocol/tests/fixtures/legacy_execution_capabilities.jsonl"
)
NODE = "gway-999"
REQUEST_ID = "0123456789abcdef0123456789abcdef"
V3_FIELDS = {
    "memory_profile_version", "profile_slot_costs", "slot_capacity",
    "memory_capacity_bytes", "profile_memory_bytes",
}


def cases():
    from gway_remote import node_exec_profile_policy as policy, node_exec_protocol as protocol
    from gway_remote import node_exec_worker as worker

    for name, operation, slots, delegated, memory in [
        ("limits", "limits", 8, False, 0),
        ("no_delegation", "runtime_profiles", 3, False, 0),
        ("standard_full_slots", "runtime_profiles", 2, True, 536870912),
        ("runtime_only_offers", "runtime_profiles", 3, True, 536870912),
        ("full_v3", "runtime_profiles", 4, True, 1207959552),
        ("v2_projection", "runtime_profiles", 4, True, 1207959552),
    ]:
        request = {"node": NODE, "request_id": REQUEST_ID, "operation": operation}
        with (
            patch.object(protocol, "require_account"),
            patch.object(worker, "configured_max_active", return_value=slots),
            patch.object(worker, "memory_delegated", return_value=delegated),
            patch.object(worker, "profile_memory_capacity", return_value=memory),
            patch.object(policy, "allowed_profiles", return_value={"standard": 300, "extended": 900}),
        ):
            reply = protocol.serve_one(json.dumps(request).encode(), hostname=NODE)
        if name == "v2_projection":
            # The current worker emits v3 extensions. Keep its v2 field subset separately.
            reply = {key: value for key, value in reply.items() if key not in V3_FIELDS}
        yield {"name": name, "request": request, "reply": reply}


class ExecutionCapabilityOracleTest(unittest.TestCase):
    def test_capability_corpus_matches_receiver(self):
        expected = [json.loads(line) for line in FIXTURE.read_text(encoding="utf-8").splitlines()]
        self.assertEqual(list(cases()), expected)

    def test_gateway_waits_only_for_ordinary_requests_with_nonzero_wait(self):
        from gway_remote import node_exec_profile_policy as policy, watchtower_exec_auth as auth

        for options, polls, negotiated in [
            ({}, True, False),
            ({"wait_seconds": 0}, False, False),
            ({"profile": "standard", "wait_seconds": 10}, False, True),
            ({"profile": "auto", "min_runtime_seconds": 60, "min_memory_mib": 128}, False, False),
            ({"profile": "auto", "min_runtime_seconds": 61, "min_memory_mib": 128}, False, True),
        ]:
            with self.subTest(options=options):
                ledger, relay = Mock(), Mock()
                ledger.get.side_effect = ValueError("request not found")
                ledger.profile_binding.return_value = {
                    "profile": "standard", "seconds": 300, "memory_max_bytes": 536870912,
                }
                ledger.profile_rejection.return_value = None
                relay.dispatch.return_value = "dispatched"
                relay.result.return_value = {"status": "succeeded"}
                gateway = auth.AuthorizedExecution(ledger, None, relay, enabled=True)
                with (
                    patch.object(gateway, "_check_start_eligibility"),
                    patch.object(gateway, "_negotiate_profile", return_value=("standard", 536870912)) as negotiate,
                    patch.object(auth, "pinned_transport"),
                    patch.object(policy, "allowed_profiles", return_value={"standard": 300}),
                ):
                    result = gateway.exec(
                        principal="f" * 24, node=NODE, request_id=REQUEST_ID, command="printf ok", **options
                    )
                self.assertEqual(result["status"], "succeeded" if polls else "dispatched")
                self.assertEqual(relay.result.call_count, int(polls))
                self.assertEqual(negotiate.call_count, int(negotiated))
                relay.dispatch.assert_called_once()

    def test_gateway_negotiation_still_requires_policy_slots_and_headroom(self):
        from gway_remote import node_exec_profile_policy as policy, watchtower_exec_auth as auth

        reply = next(case["reply"] for case in cases() if case["name"] == "standard_full_slots")
        gateway = auth.AuthorizedExecution(Mock(), None, Mock(), enabled=True)
        gateway.relay.transport.invoke.return_value = reply
        deadline = time.monotonic() + 60
        with (
            patch.object(auth.secrets, "token_hex", return_value=REQUEST_ID),
            patch.object(policy, "allowed_profiles", return_value={"standard": 300}),
        ):
            self.assertEqual(gateway._negotiate_profile(NODE, ("standard",), deadline), ("standard", 536870912))
            gateway.relay.transport.invoke.return_value = reply | {
                "slot_capacity": 3, "concurrent_jobs_per_node": 3,
            }
            with self.assertRaisesRegex(PermissionError, "node memory profile not negotiated"):
                gateway._negotiate_profile(NODE, ("standard",), deadline)
        with patch.object(policy, "allowed_profiles", return_value={}):
            with self.assertRaisesRegex(PermissionError, "gateway runtime profile not enabled"):
                gateway._negotiate_profile(NODE, ("standard",), deadline)
        gateway.relay.dispatch.assert_not_called()
