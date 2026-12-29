"""Check the Rust test fixtures without a node: python3 -B tests/legacy_execution_parity_test.py PYTHON_CHECKOUT."""

from contextlib import ExitStack
import json
from pathlib import Path
from shutil import copyfile
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import Mock, patch

from bearer_authority_oracle import BearerAuthorityOracleTest
from execution_capability_oracle import ExecutionCapabilityOracleTest
from gateway_receipt_oracle import GatewayReceiptOracleTest
from legacy_receipt_oracle import LegacyReceiptOracleTest

BASELINE = "0731157f7281f8be82d7766f3c5ebc1bc39cd50f"
ROOT = Path(__file__).resolve().parents[1]
PROTOCOL = ROOT / "crates/remote-protocol"
FIXTURES = PROTOCOL / "tests/fixtures"


class LegacyExecutionParityTest(unittest.TestCase):
    def test_execution_digest_corpus_matches_pinned_python(self):
        from gway_remote.watchtower_exec_transport import _digest
        from gway_remote.node_exec_contract import DEFAULT_MEMORY_BYTES, validate_command

        fixture = ROOT / "crates/remote-ledger/tests/fixtures/legacy_execution_digests.jsonl"
        with fixture.open(encoding="utf-8") as cases:
            for line in cases:
                case = json.loads(line)
                with self.subTest(case=case["name"]):
                    node, command, principal, host_key, profile, memory = (
                        case[field] for field in ("node", "command", "principal", "host_key",
                                                  "profile", "memory_max_bytes")
                    )
                    validate_command(node, command)
                    self.assertEqual(_digest(node, command, principal, host_key, profile, memory),
                                     case["digest"])
                    if case["profile_version"] == 2:
                        self.assertEqual(
                            _digest(node, command, principal, host_key, profile, DEFAULT_MEMORY_BYTES),
                            case["digest"],
                        )

    def test_git_sha_and_digest_cannot_substitute_for_request_id(self):
        with TemporaryDirectory(prefix="legacy-id-compile-fail-") as scratch:
            project = Path(scratch)
            dependency_path = json.dumps(PROTOCOL.as_posix(), ensure_ascii=False)
            manifest = project / "Cargo.toml"
            manifest.write_text(
                '[package]\nname = "legacy-id-compile-fail"\nversion = "0.0.0"\n'
                'edition = "2024"\n\n[dependencies]\n'
                f'remote-protocol = {{ path = {dependency_path} }}\n',
                encoding="utf-8",
            )
            copyfile(ROOT / "Cargo.lock", project / "Cargo.lock")
            (project / "src").mkdir()
            copyfile(FIXTURES / "distinct_ids.rs", project / "src/main.rs")
            result = subprocess.run(
                ["cargo", "check", "--offline", "--message-format=json",
                 "--manifest-path", manifest, "--target-dir", project / "target"],
                cwd=ROOT, capture_output=True, text=True,
            )

        diagnostics = [
            item["message"]
            for item in map(json.loads, result.stdout.splitlines())
            if item["reason"] == "compiler-message"
        ]
        mismatches = [
            item["message"] for item in diagnostics
            if (item.get("code") or {}).get("code") == "E0308"
        ]
        self.assertNotEqual(result.returncode, 0)
        self.assertCountEqual(mismatches, [
            "mismatched types",
            "mismatched types",
        ], result.stderr)
        expected_types = {
            span["label"]
            for item in diagnostics if (item.get("code") or {}).get("code") == "E0308"
            for span in item["spans"] if span["is_primary"]
        }
        self.assertEqual(expected_types, {
            "expected `RequestId`, found `CommitSha`",
            "expected `RequestId`, found `Sha256Digest`",
        })

    def test_rust_wire_fixtures_reach_the_expected_python_handler(self):
        from gway_remote import node_exec_profile_policy, node_exec_protocol, node_exec_worker

        for line in (FIXTURES / "legacy_exec_requests.jsonl").read_text(encoding="utf-8").splitlines():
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
