"""Offline differential check: python3 -B tests/legacy_inventory_test.py PYTHON_CHECKOUT."""

import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import Mock, patch

BASELINE = "0731157f7281f8be82d7766f3c5ebc1bc39cd50f"
NODE = "gway-999"
REQUEST_ID = "0123456789abcdef" * 2
INVENTORY_PATH = Path(__file__).resolve().parents[1] / "contracts" / "legacy-inventory.json"


class LegacyInventoryTest(unittest.TestCase):
    def setUp(self):
        inventory = json.loads(INVENTORY_PATH.read_text(encoding="utf-8"))
        self.assertEqual(inventory["baseline"]["commit"], BASELINE)
        self.receiver = inventory["receiver"]

    def test_receiver_inventory_matches_baseline(self):
        from gway_remote import node_exec_protocol

        operations = self.receiver["operations"]
        self.assertEqual(operations.keys(), node_exec_protocol.OPERATIONS.keys())
        for operation, expected_fields in node_exec_protocol.OPERATIONS.items():
            with self.subTest(operation=operation):
                self.assertCountEqual(operations[operation]["required_fields"], expected_fields)

    def test_profile_field_sets_at_receiver(self):
        from gway_remote import node_exec_protocol

        operations = self.receiver["operations"]
        for operation, entry in operations.items():
            profile_fields = entry["conditional_required_fields"]
            self.assertEqual(
                profile_fields,
                {"profile_version=3": ["memory_max_bytes"]}
                if operation in ("submit_profile", "result_profile", "cancel_profile")
                else {},
            )
            if not profile_fields:
                continue
            for version in (2, 3):
                with self.subTest(operation=operation, version=version):
                    request = dict.fromkeys(entry["required_fields"])
                    # A deliberately bad ID proves the field gate passed without touching a worker.
                    request.update(operation=operation, node=NODE, request_id="invalid", profile_version=version)
                    if version == 3:
                        request["memory_max_bytes"] = 512 * 2**20
                    jobs = Mock()
                    with patch.object(node_exec_protocol, "require_account"):
                        with self.assertRaisesRegex(ValueError, "^invalid request ID$"):
                            node_exec_protocol.serve_one(json.dumps(request).encode(), jobs=jobs, hostname=NODE)
                        if version == 3:
                            del request["memory_max_bytes"]
                        else:
                            request["memory_max_bytes"] = 512 * 2**20
                        with self.assertRaisesRegex(ValueError, "^invalid request fields$"):
                            node_exec_protocol.serve_one(json.dumps(request).encode(), jobs=jobs, hostname=NODE)
                    self.assertEqual(jobs.mock_calls, [])

    def test_documented_frame_boundary_against_receiver(self):
        from gway_remote import node_exec_protocol

        body = json.dumps({"operation": "cancel", "node": NODE, "request_id": REQUEST_ID}).encode()
        limit = self.receiver["max_request_bytes"]
        self.assertGreater(limit, len(body))
        for size in (limit - 1, limit, limit + 1):
            with self.subTest(size=size):
                frame = body.ljust(size, b" ")
                jobs = Mock()
                jobs.row.return_value = {"node": NODE}
                jobs.cancel.return_value = "cancelled"
                with patch.object(node_exec_protocol, "require_account"):
                    if size > limit:
                        with self.assertRaisesRegex(ValueError, "^oversized request$"):
                            node_exec_protocol.serve_one(frame, jobs=jobs, hostname=NODE)
                        self.assertEqual(jobs.mock_calls, [])
                    else:
                        self.assertEqual(
                            node_exec_protocol.serve_one(frame, jobs=jobs, hostname=NODE),
                            {"node": NODE, "request_id": REQUEST_ID, "status": "cancelled"},
                        )
                        jobs.cancel.assert_called_once_with(REQUEST_ID)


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
