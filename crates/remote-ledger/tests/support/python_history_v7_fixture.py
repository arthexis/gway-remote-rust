"""Drive the real Python 7 authority on a disposable synthetic database."""
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch
import sqlite3
import sys

from gway_remote import periodic_execution_health as periodic
from gway_remote.mcp_health_probe_contract import NODE, nonce_command
from gway_remote.mcp_health_probe_execution import ProbeExecution
from gway_remote.periodic_health_contract import RETENTION, request_id
from gway_remote.watchtower_exec_transport import RequestLedger, TransitionOwnershipMismatch

path, action = Path(sys.argv[1]), sys.argv[2]
timer_node, other = "gway-880007", "gway-880008"
ledger = RequestLedger(path, timer_nodes=(timer_node, other))
fence, pin = "fa" * 16, "aa" * 32
slot = RETENTION + 1
next_slot = slot + RETENTION + 1
principal, rid = "13" * 12, "12" * 16
probe_args = {"node": NODE, "request_id": rid, "command": nonce_command(rid), "wait_seconds": 0}


def ordinary(candidate):
    return ledger.reserve(
        request_id=candidate, node=other, command="echo V7_SYNTHETIC_PAYLOAD",
        principal="01" * 12, host_key_sha256=pin,
        expires_at=(datetime.now(timezone.utc) + timedelta(minutes=15)).isoformat(),
    )


def probe():
    transport = Mock()
    execution = SimpleNamespace(ledger=ledger, relay=SimpleNamespace(transport=transport))
    adapter = ProbeExecution(execution)
    adapter._check = Mock(return_value=pin)
    return adapter, transport


if action == "prepare":
    # Only the old timer clock survived. Its history below slot 1 is unknown.
    with sqlite3.connect(path) as old:
        old.execute("CREATE TABLE periodic_health_clock (singleton INTEGER PRIMARY KEY CHECK(singleton=1), slot INTEGER NOT NULL)")
        old.execute("INSERT INTO periodic_health_clock VALUES(1,?)", (slot,))
    path.chmod(0o600)
    future = request_id(timer_node, next_slot + 1)
    try:
        ordinary(future)
    except PermissionError:
        pass
    else:
        raise AssertionError("ordinary admission consumed another node's future timer ID")
    assert ordinary("01" * 16)["state"] == "reserved"
    assert ledger.claim_dispatch("01" * 16)
    ledger.mark_dispatched("01" * 16, confirmed=False)
    assert periodic.claim(ledger, timer_node, slot, pin)
    assert periodic.claim(ledger, timer_node, next_slot, pin)
    adapter, transport = probe()
    transport.invoke.return_value = {"node": NODE, "request_id": rid, "status": "accepted"}
    assert adapter.start(principal, probe_args)["status"] == "dispatched"
    ledger.freeze_for_gateway_cutover(fence)
elif action == "reconcile":
    try:
        ledger.thaw_admission(fence)
    except TransitionOwnershipMismatch:
        pass
    else:
        raise AssertionError("legacy transition released cutover hold")
    adapter, transport = probe()
    terminal = {"node": NODE, "request_id": rid, "schema": 1, "status": "succeeded", "nonce_match": True}
    transport.invoke.return_value = terminal
    assert adapter.result(principal, {"request_id": rid}) == terminal
    transport.invoke.assert_called_once_with({"operation": "health_probe_result", "node": NODE, "request_id": rid})
    assert adapter.start(principal, probe_args) == terminal
    assert transport.invoke.call_count == 1
    with patch.object(periodic, "_invoke", return_value="succeeded") as result:
        execution = SimpleNamespace(ledger=ledger)
        assert periodic._result(execution, timer_node, pin, next_slot) == "succeeded"
        result.assert_called_once_with(execution, timer_node, pin, next_slot, "periodic_health_result")
    assert ledger.get("01" * 16)["state"] == "uncertain"
else:
    raise AssertionError(f"unknown fixture action {action}")
