"""Exercise node and gateway reply shapes with synthetic storage and transport."""

import json
from pathlib import Path
import unittest
from unittest.mock import MagicMock, Mock, patch

FIXTURE = Path(__file__).resolve().parents[1] / (
    "crates/remote-protocol/tests/fixtures/legacy_execution_receipts.jsonl"
)
NODE = "gway-999"
REQUEST_ID = "0123456789abcdef0123456789abcdef"
STARTED = "2026-01-02T03:04:05+00:00"
FINISHED = "2026-01-02T03:04:06+00:00"


def worker_row(state, **fields):
    return {
        "node": NODE, "status": state, "output": b"", "launch_diagnostic": "",
        "truncated": False, "exit_code": None, "started_at": None,
        "finished_at": None, "cancel_requested": False,
    } | fields


def cases():
    from gway_remote import node_exec_profile_policy as policy, node_exec_protocol as protocol
    from gway_remote import node_exec_worker as worker

    v2 = {"profile_version": 2, "runtime_seconds": 300}
    v3 = {"profile_version": 3, "runtime_seconds": 900, "memory_max_bytes": 1073741824}
    for name, operation, fields in [
        ("accepted", "submit", {"command": "printf ok"}),
        ("capacity", "submit", {"command": "printf ok"}),
        ("worker_readiness", "submit", {"command": "printf ok"}),
        ("profile_accepted", "submit_profile", v2 | {"profile": "standard", "command": "printf ok"}),
        ("profile_capacity", "submit_profile", v3 | {"profile": "extended", "command": "printf ok"}),
        ("cancel_requested", "cancel", {}),
        ("cancel_terminal", "cancel_profile", v3),
        ("active", "result", {"cursor": 0}),
        ("succeeded", "result_profile", v2 | {"cursor": 0}),
        ("expired", "result", {"cursor": 0}),
        ("launch_failed", "result", {"cursor": 0}),
    ]:
        request = {"node": NODE, "request_id": REQUEST_ID, "operation": operation} | fields
        jobs = MagicMock()
        stored_row = jobs.connection.return_value.__enter__.return_value.execute.return_value.fetchone
        jobs.row.return_value = worker_row("running")
        jobs.runtime_profile_binding.return_value = fields.get("runtime_seconds")
        jobs.runtime_memory_binding.return_value = fields.get("memory_max_bytes", 134217728)
        if name == "capacity":
            jobs.submit.side_effect = worker.ExecutorBusy("executor busy")
        elif name == "worker_readiness":
            jobs.submit.side_effect = RuntimeError("executor user manager unavailable")
        elif name == "profile_capacity":
            jobs.submit.side_effect = RuntimeError("executor admission closed")
        elif operation.startswith("cancel"):
            jobs.row.return_value = worker_row("running" if name == "cancel_requested" else "succeeded")
            stored_row.return_value = None
            jobs.cancel.side_effect = lambda rid: worker.Jobs.cancel(jobs, rid, execute=Mock())
        elif operation.startswith("result"):
            if name == "active":
                jobs.row.return_value = worker_row(
                    "running", started_at=STARTED, output="café marker".encode(), cancel_requested=True
                )
                jobs.finalize_cleanup.return_value = False
            elif name == "succeeded":
                jobs.row.return_value = worker_row(
                    "succeeded", started_at=STARTED, finished_at=FINISHED,
                    output=b"terminal marker", exit_code=0
                )
            elif name == "launch_failed":
                jobs.row.return_value = worker_row(
                    "failed", finished_at=FINISHED, launch_diagnostic="synthetic launch diagnostic"
                )
            elif name == "expired":
                jobs.row.side_effect = ValueError("job not found")
                stored_row.return_value = {
                    "node": NODE, "status": "unknown",
                }
            jobs.result.side_effect = lambda rid, offset: worker.Jobs.result(jobs, rid, offset)
        with (
            patch.object(protocol, "require_account"),
            patch.object(worker, "require_account"),
            patch.object(worker, "user_manager_env", return_value={}),
            patch.object(worker, "_is_stale", return_value=False),
            patch.object(policy, "allowed_profiles", return_value={"standard": 300, "extended": 900}),
        ):
            reply = protocol.serve_one(json.dumps(request).encode(), jobs=jobs, hostname=NODE)
        yield {"name": name, "request": request, "reply": reply}


class LegacyReceiptOracleTest(unittest.TestCase):
    def test_corpus_matches_node_receiver_and_worker(self):
        from gway_remote.node_exec_contract import validate_transition

        expected = [json.loads(line) for line in FIXTURE.read_text(encoding="utf-8").splitlines()]
        self.assertEqual(list(cases()), expected)
        with self.assertRaisesRegex(ValueError, "invalid job state transition"):
            validate_transition("queued", "failed")

    def test_gateway_preserves_uncertainty_after_transport_attempt(self):
        from gway_remote.watchtower_exec_transport import DormantRelay

        ledger, transport = Mock(), Mock()
        ledger.profile_binding.return_value = None
        relay = DormantRelay(ledger, transport, enabled=True)
        row = {"node": NODE, "request_id": REQUEST_ID, "command": "printf ok", "state": "uncertain"}
        with patch.object(relay, "_authorized_row", return_value=row):
            transport.invoke.return_value = {
                "node": NODE, "request_id": REQUEST_ID, "status": "rejected", "failure_stage": "worker_readiness",
            }
            self.assertEqual(relay.dispatch(REQUEST_ID), {"status": "uncertain", "failure_stage": "worker_readiness"})
            transport.invoke.assert_called_once()
            ledger.mark_dispatched.assert_called_once_with(REQUEST_ID, confirmed=False)
            transport.invoke.reset_mock()
            ledger.mark_dispatched.reset_mock()
            transport.invoke.side_effect = ValueError("malformed reply")
            self.assertEqual(relay.dispatch(REQUEST_ID), "uncertain")
            transport.invoke.assert_called_once()
            ledger.mark_dispatched.assert_called_once_with(REQUEST_ID, confirmed=False)

            transport.invoke.reset_mock()
            self.assertEqual(relay.result(REQUEST_ID), {
                "node": NODE, "request_id": REQUEST_ID, "status": "uncertain",
                "result_available": False, "reason": "node_result_unavailable",
            })
            transport.invoke.assert_called_once_with({
                "operation": "result", "node": NODE, "request_id": REQUEST_ID, "cursor": 0,
            })
