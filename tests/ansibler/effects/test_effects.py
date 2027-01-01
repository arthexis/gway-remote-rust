"""Static A5 contracts. The descriptor aliases have no executable modules."""

import copy
import json
from dataclasses import replace
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from ansibler.declaration import decode
from ansibler.effects import Condition, Effect, InvalidEffect, Pin, Resource, reviewed
from ansibler.graph import scan
from ansibler.lifecycle import Authority, Evidence, Step, analyze
from ansibler.policy import check

ROOT = Path(__file__).resolve().parent
CATALOG = Pin(
    "fixture.gway.provider_catalog", "0.1.0",
    "d483a1188dea1d5c3fdaa4f03a8fb84065c66986ecba312966b3ef8c86420093",
)
LEDGER = Pin(
    "fixture.gway.ledger_transition", "0.1.0",
    "2694a14646cf5dd4b2b771c288ba4d25c730b6c9145ca97388bd89aabe5f26a4",
)
PRE, CUT, POST = ("hooks/pre_cut.yml", "hooks/cut.yml", "hooks/post_cut.yml")


def controller_authority():
    # Independent fixture policy. Do not read candidate declarations, tasks,
    # references, descriptor bytes or computed digests to make this policy.
    release = decode({
        "version": 2,
        "provider": "remote_rust",
        "revision": "a5_effects",
        "authority": {"profile": "remote_rust", "paths": {"ledger": "local", "secondary": "other"}},
        "services": {"installer": {"needs": []}},
        "timers": {"tick": {"service": "installer"}},
        "stores": {
            "ledger": {"owner": "installer", "writers": ["installer"]},
            "secondary": {"owner": "installer", "writers": ["installer"]},
        },
        "migrations": {},
        "entrypoints": [],
        "hooks": {"pre_cut": [PRE], "cut": [CUT], "post_cut": [POST]},
    })
    ledger_read = Step(PRE, LEDGER, "observe_ledger", Resource.STORE, "ledger", Effect.OBSERVE)
    catalog_read = Step(PRE, CATALOG, "observe_catalog", Resource.STORE, "ledger", Effect.OBSERVE)
    return Authority(release, (
        ledger_read,
        catalog_read,
        replace(ledger_read, hook=CUT),
        replace(ledger_read, hook=CUT, operation="upgrade_ledger", effect=Effect.WRITE),
        replace(catalog_read, hook=CUT),
        replace(catalog_read, hook=CUT, operation="register_provider", effect=Effect.WRITE),
        replace(ledger_read, hook=POST),
        replace(catalog_read, hook=POST),
    ))


class A5Effects(unittest.TestCase):
    def setUp(self):
        self.authority = controller_authority()
        self.consumer = json.loads((ROOT / "consumer.json").read_bytes())
        self.references = json.loads((ROOT / "references.json").read_bytes())
        self.descriptors = {
            CATALOG: (ROOT / "provider-catalog.v1.json").read_bytes(),
            LEDGER: (ROOT / "ledger-transition.v1.json").read_bytes(),
        }

    def scan(self, documents):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for relative, value in documents.items():
                dest = root / relative
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_text(json.dumps(value), encoding="utf-8")
            return scan(root)

    def compare(self, graph, refs=None):
        references = self.references if refs is None else refs
        with patch("subprocess.Popen", side_effect=AssertionError("static analysis spawned a process")):
            return analyze(
                graph, self.authority, self.descriptors,
                {hook: json.dumps(record).encode() for hook, record in references.items()},
            )

    def test_descriptions_keep_policy_refusals_and_runtime_obligations(self):
        graph = self.scan(self.consumer)
        result = self.compare(graph)
        self.assertEqual(result.policy_graph, check(graph))
        self.assertIn("PHASE002", {item.rule for item in result.policy_graph.diagnostics})
        self.assertEqual([item.write.contract.operation for item in result.pending],
                         ["upgrade_ledger", "register_provider"])
        for item in result.pending:
            self.assertEqual(item.store.name, "ledger")
            self.assertEqual([timer.name for timer in item.timers], ["tick"])
            self.assertEqual(item.write.contract.requires,
                             (Condition.FENCED, Condition.QUIESCED, Condition.BACKUP))
            self.assertEqual((item.before.phase, item.write.phase, item.after.phase),
                             ("pre_cut", "cut", "post_cut"))
            self.assertEqual(item.outstanding, (Evidence.READBACK, Evidence.RECOVERY))

    def test_target_order_arguments_and_dynamic_context_refuse(self):
        original = self.consumer[CUT]
        for tasks, rule in (
            ([original[1], original[0], *original[2:]], "EFFECT006"),
            ([*original[2:], *original[:2]], "LIFE002"),
        ):
            with self.subTest(rule=rule), self.assertRaisesRegex(InvalidEffect, "^" + rule + "$"):
                self.compare(self.scan({**self.consumer, CUT: tasks}))

        for target, rule in (("missing", "EFFECT005"), ("secondary", "LIFE002"),
                             ("{{ target }}", "EFFECT004")):
            with self.subTest(target=target), self.assertRaisesRegex(InvalidEffect, "^" + rule + "$"):
                docs = copy.deepcopy(self.consumer)
                for task in docs[CUT][:2]:
                    task[LEDGER.fqcn]["resource"] = target
                self.compare(self.scan(docs))

        docs = copy.deepcopy(self.consumer)
        docs[CUT][1][LEDGER.fqcn]["argv"] = ["unexpected"]
        with self.assertRaisesRegex(InvalidEffect, "^EFFECT001$"):
            self.compare(self.scan(docs))

        docs = copy.deepcopy(self.consumer)
        docs[CUT][1]["when"] = "enabled"
        graph = self.scan(docs)
        with self.assertRaisesRegex(InvalidEffect, "^EFFECT004$"):
            self.compare(graph)
        self.assertIn("PHASE003", {item.rule for item in check(graph).diagnostics})

    def test_exact_descriptor_bytes_and_consumer_reference_pins(self):
        for pin, raw in self.descriptors.items():
            with self.subTest(fqcn=pin.fqcn):
                with self.assertRaisesRegex(InvalidEffect, "^EFFECT002$"):
                    reviewed(pin, raw + b"\n")
                with self.assertRaisesRegex(InvalidEffect, "^EFFECT002$"):
                    reviewed(replace(pin, version="0.1.1"), raw)
        graph = self.scan(self.consumer)
        for field, value in (("sha256", "0" * 64), ("version", "0.1.1")):
            refs = copy.deepcopy(self.references)
            refs[CUT]["references"][0][field] = value
            with self.subTest(field=field), self.assertRaisesRegex(InvalidEffect, "^EFFECT003$"):
                self.compare(graph, refs)


if __name__ == "__main__":
    unittest.main()
