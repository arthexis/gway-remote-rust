"""Generate synthetic first-content receipts through the pinned gateway with mocked I/O."""

from email.message import Message
from io import BytesIO
import json
from pathlib import Path
import unittest
from unittest.mock import MagicMock, Mock, patch

from legacy_receipt_oracle import NODE, REQUEST_ID, FINISHED, STARTED, worker_row

FIXTURE = Path(__file__).resolve().parents[1] / (
    "crates/remote-protocol/tests/fixtures/gateway_execution_receipts.jsonl"
)
PRINCIPAL = "f" * 24
STANDARD = {"profile": "standard", "seconds": 300, "memory_max_bytes": 536870912}
EXTENDED = {"profile": "extended", "seconds": 900, "memory_max_bytes": 1073741824}
EXEC_ARGS = {"node": NODE, "request_id": REQUEST_ID, "command": "printf ok"}
FOLLOW_UP = {"request_id": REQUEST_ID}


def first_content(execution, name, arguments):
    from gway_remote import mcp_bearer_gateway as gateway

    message = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": name, "arguments": arguments}}
    raw = json.dumps(message).encode()
    handler = Mock()
    handler.headers = Message()
    handler.headers["Content-Type"] = "application/json"
    handler.headers["Content-Length"] = str(len(raw))
    handler.rfile = BytesIO(raw)
    handler.wfile = BytesIO()
    handler.server.execution = execution
    handler.server.bridge_transport = None
    handler.server.registry.execution_principal.return_value = PRINCIPAL
    with patch.object(gateway, "FailureReceipts"):
        gateway.Handler._process_authenticated(handler, "fixture-bearer", False, True)
    return json.loads(handler.wfile.getvalue())["result"]["content"][0]["text"]


def worker_reply(state, cursor=0):
    from gway_remote.node_exec_worker import Jobs

    jobs = MagicMock()
    if state == "expired":
        jobs.row.side_effect = ValueError("job not found")
        jobs.connection.return_value.__enter__.return_value.execute.return_value.fetchone.return_value = {
            "node": NODE, "status": "succeeded",
        }
    else:
        jobs.row.return_value = worker_row(
            state, output=b"fixture output", started_at=STARTED, finished_at=FINISHED, exit_code=0
        )
    return Jobs.result(jobs, REQUEST_ID, cursor)


def cases():
    from gway_remote import node_exec_profile_policy as policy
    from gway_remote import watchtower_exec_auth as auth, watchtower_exec_transport as relay_module
    from gway_remote.node_exec_contract import profile_wire_fields

    auto_legacy = {"profile": "auto", "min_runtime_seconds": 60, "min_memory_mib": 128}
    auto_extended = {"profile": "auto", "min_runtime_seconds": 300, "min_memory_mib": 513}
    plans = [
        ("bare_completed", "node_exec", {}, None, "succeeded", None, "replay"),
        ("bare_failed", "node_exec", {}, None, "failed", None, "replay"),
        ("profile_v2_replay", "node_exec", {"profile": "standard"},
         {"profile": "standard", "seconds": 300}, "succeeded", None, "replay"),
        ("bare_dispatched", "node_exec", {"wait_seconds": 0}, None, "dispatched", None, "accepted"),
        ("worker_readiness", "node_exec", {}, None, "dispatching", None, "worker_readiness"),
        ("inline_result", "node_exec", {}, None, "dispatched", None, "inline_result"),
        ("inline_unavailable", "node_exec", {}, None, "failed", None, "inline_unavailable"),
        ("start_legacy_rejected", "node_exec", {}, None, "dispatched", None, "capacity_exhausted"),
        ("start_explicit", "node_exec", {"profile": "standard"}, STANDARD, "dispatched", None, "accepted"),
        ("start_auto_legacy", "node_exec", auto_legacy, None, "dispatched", None, "accepted"),
        ("start_auto_extended", "node_exec", auto_extended, EXTENDED, "dispatched", None, "accepted"),
        ("start_profile_rejected", "node_exec", {"profile": "standard"}, STANDARD, "dispatched",
         "capacity_or_admission", "capacity_or_admission"),
        ("start_deadline", "node_exec", {"profile": "standard"}, STANDARD, "failed",
         "dispatch_deadline_exhausted", "replay"),
        ("result_unavailable", "node_result", {}, None, "uncertain", None, "transport_failure"),
        ("result_profile_unavailable", "node_result", {}, STANDARD, "dispatched", None, "transport_failure"),
        ("result_legacy_rejected", "node_result", {}, None, "failed", "capacity_exhausted", "not_invoked"),
        ("result_profile_rejected", "node_result", {}, STANDARD, "failed", "capacity_or_admission", "not_invoked"),
        ("result_expired", "node_result", {}, STANDARD, "dispatched", None, "expired"),
        ("result_cursor", "node_result", {"cursor": 3}, None, "dispatched", None, "result"),
        ("cancel_requested", "node_cancel", {}, STANDARD, "dispatched", None, "cancel_requested"),
        ("cancel_terminal", "node_cancel", {}, None, "dispatched", None, "succeeded"),
        ("cancel_deadline", "node_cancel", {}, STANDARD, "failed", "dispatch_deadline_exhausted", "not_invoked"),
    ]
    for label, name, options, binding, state, rejection, plan in plans:
        ledger, transport = Mock(), Mock()
        transport.node.node = NODE
        transport.node.host_key_sha256 = "fixture-host-key"
        ledger.profile_binding.return_value = binding
        ledger.profile_rejection.return_value = rejection
        row = {
            "node": NODE, "request_id": REQUEST_ID, "principal": PRINCIPAL, "command": EXEC_ARGS["command"],
            "host_key_sha256": transport.node.host_key_sha256, "command_sha256": "fixture-digest", "state": state,
        }
        fresh = name == "node_exec" and plan != "replay"
        ledger.get.side_effect = [ValueError("request not found"), row, row] if fresh else None
        ledger.get.return_value = row
        ledger.claim_dispatch.return_value = fresh
        relay = relay_module.DormantRelay(ledger, transport, enabled=True)
        execution = auth.AuthorizedExecution(ledger, None, relay, enabled=True)
        args = (EXEC_ARGS if name == "node_exec" else FOLLOW_UP) | options
        envelope = {"node": NODE, "request_id": REQUEST_ID} | (profile_wire_fields(binding) if binding else {})

        def invoke(payload, **kwargs):
            operation = payload["operation"]
            if operation.startswith("submit"):
                if plan in ("capacity_exhausted", "capacity_or_admission"):
                    return envelope | {"status": "rejected", "reason": plan}
                if plan == "worker_readiness":
                    return envelope | {"status": "rejected", "failure_stage": plan}
                return envelope | {"status": "accepted"}
            if plan in ("inline_unavailable", "transport_failure"):
                raise ValueError("synthetic unreadable reply")
            if operation.startswith("result"):
                assert payload["cursor"] == args.get("cursor", 0)
                return worker_reply("expired" if plan == "expired" else "succeeded", payload["cursor"]) | envelope
            assert operation.startswith("cancel")
            return envelope | {"status": plan}

        transport.invoke.side_effect = invoke
        with (
            patch.object(execution, "_check_start_eligibility"),
            patch.object(execution, "_bound_digest", return_value="fixture-digest"),
            patch.object(execution, "_negotiate_profile", return_value=(
                (binding["profile"], binding.get("memory_max_bytes", 134217728)) if binding else (None, None)
            )),
            patch.object(policy, "allowed_profiles", return_value={"standard": 300, "extended": 900}),
        ):
            reply = json.loads(first_content(execution, name, args))
        if plan in ("replay", "not_invoked"):
            transport.invoke.assert_not_called()
        if plan in ("worker_readiness", "transport_failure", "inline_unavailable"):
            assert "dispatched" not in reply
        yield {"name": label, "tool": name, "args": args, "binding": binding, "reply": reply}


class GatewayReceiptOracleTest(unittest.TestCase):
    def test_first_content_matches_the_pinned_gateway(self):
        expected = [json.loads(line) for line in FIXTURE.read_text(encoding="utf-8").splitlines()]
        self.assertEqual(list(cases()), expected)

    def test_follow_up_catalog_and_gateway_accept_only_the_public_argument_keys(self):
        from gway_remote.mcp_gateway_catalog import EXEC_TOOLS

        execution = Mock()
        execution.result.return_value = {"test": "result"}
        execution.cancel.return_value = {"test": "cancel"}
        for name, keys, operation in [
            ("node_result", {"request_id", "cursor"}, execution.result),
            ("node_cancel", {"request_id"}, execution.cancel),
        ]:
            schema = next(tool["inputSchema"] for tool in EXEC_TOOLS if tool["name"] == name)
            self.assertEqual(set(schema["properties"]), keys)
            self.assertEqual(schema["required"], ["request_id"])
            self.assertFalse(schema["additionalProperties"])
            operation.reset_mock()
            first_content(execution, name, FOLLOW_UP)
            operation.assert_called_once_with(principal=PRINCIPAL, **FOLLOW_UP)
            for field in {"node", "principal", "profile"} | ({"cursor"} if name == "node_cancel" else set()):
                operation.reset_mock()
                first_content(execution, name, FOLLOW_UP | {field: "unsupported"})
                operation.assert_not_called()
