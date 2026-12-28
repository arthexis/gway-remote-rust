"""Check the Rust test fixtures without a node: python3 -B tests/legacy_execution_parity_test.py PYTHON_CHECKOUT."""

from contextlib import ExitStack
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import Mock, patch

BASELINE = "0731157f7281f8be82d7766f3c5ebc1bc39cd50f"
FIXTURES = Path(__file__).resolve().parents[1] / (
    "crates/remote-protocol/tests/fixtures/legacy_exec_requests.jsonl"
)


class LegacyExecutionParityTest(unittest.TestCase):
    def test_rust_wire_fixtures_reach_the_expected_python_handler(self):
        from gway_remote import node_exec_profile_policy, node_exec_protocol, node_exec_worker

        for line in FIXTURES.read_text(encoding="utf-8").splitlines():
            request = json.loads(line)
            operation, node, request_id = (request[key] for key in ("operation", "node", "request_id"))
            with self.subTest(operation=operation, version=request.get("profile_version")):
                jobs = Mock()
                jobs.row.return_value = jobs.result.return_value = {"node": node, "request_id": request_id}
                jobs.cancel.return_value = "cancelled"
                jobs.runtime_profile_binding.return_value = request.get("runtime_seconds")
                jobs.runtime_memory_binding.return_value = request.get("memory_max_bytes", 134_217_728)
                with ExitStack() as mocks:
                    mocks.enter_context(patch.object(node_exec_protocol, "require_account"))
                    mocks.enter_context(patch.object(node_exec_worker, "configured_max_active", return_value=4))
                    mocks.enter_context(patch.object(node_exec_worker, "memory_delegated", return_value=False))
                    mocks.enter_context(
                        patch.object(
                            node_exec_profile_policy, "allowed_profiles",
                            return_value={"standard": 300, "extended": 900},
                        )
                    )
                    response = node_exec_protocol.serve_one(line.encode(), jobs=jobs, hostname=node)
                self.assertEqual((response["node"], response["request_id"]), (node, request_id))
                if operation.startswith("submit"):
                    options = {"request_id": request_id}
                    if "profile" in request:
                        options["experimental_profile"] = request["profile"]
                    if "memory_max_bytes" in request:
                        options["memory_max_bytes"] = request["memory_max_bytes"]
                    jobs.submit.assert_called_once_with(node, request["command"], **options)
                    self.assertEqual(response["status"], "accepted")
                elif operation.startswith("result"):
                    jobs.result.assert_called_once_with(request_id, request["cursor"])
                elif operation.startswith("cancel"):
                    jobs.cancel.assert_called_once_with(request_id)
                    self.assertEqual(response["status"], "cancelled")
                else:
                    self.assertEqual(jobs.mock_calls, [])
                    self.assertEqual(response["concurrent_jobs_per_node"], 4)
                if "profile_version" in request:
                    self.assertEqual(response["profile_version"], request["profile_version"])
                    self.assertEqual(response.get("memory_max_bytes"), request.get("memory_max_bytes"))


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit(__doc__)
    checkout = Path(sys.argv.pop()).resolve()
    head = subprocess.check_output(["git", "-C", checkout, "rev-parse", "HEAD"], text=True).strip()
    if head != BASELINE or not (checkout / "gway_remote" / "node_exec_protocol.py").is_file():
        raise SystemExit(f"Supply a gway-remote checkout at {BASELINE}")
    if subprocess.check_output(
        ["git", "-C", checkout, "status", "--porcelain", "--", "gway_remote"], text=True
    ):
        raise SystemExit("The baseline Python package must have a clean working tree")
    sys.path.insert(0, str(checkout))
    unittest.main()
