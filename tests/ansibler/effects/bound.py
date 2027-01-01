"""Offline A5 policy and typed argument handoff for the disposable owner."""

import hashlib
import json
import tempfile
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

from ansibler.bindings import Argument, Binding, Kind, Package, Policy, Reference, Source, compare_bound
from ansibler.declaration import Hook, Migration
from ansibler.effects import Effect, InvalidEffect
from ansibler.graph import scan
from ansibler.lifecycle import Evidence
from ansibler.policy import check

from test_effects import CATALOG, LEDGER, ROOT, controller_authority

LAB = Path("/lab")
MIGRATION = "migrations/a5_effects/ledger/main.yml"
ENGINE = LAB / "engine/extensions/gway"
INSTALLED = LAB / "owner/ansible_collections/ansibler/gway/plugins/modules/provider_register.py"


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def compare(attempt, ledger_id, snapshot, generation, manifest):
    # The controller supplies values from the separately checked source image,
    # protected backup, canonical manifest and current admission attempt.
    policy = controller_authority()
    pre_l, pre_c, cut_l, upgrade, cut_c, register, post_l, post_c = policy.steps
    release = replace(
        policy.release,
        migrations=(Migration("ledger", 11, 14, MIGRATION),),
        hooks=(*policy.release.hooks, Hook("cut", MIGRATION)),
    )
    upgrade = replace(upgrade, hook=MIGRATION)
    cut_l = replace(cut_l, hook=MIGRATION)
    sources = []

    def protected(step, name, kind, ref, value):
        sources.append(Source(attempt, release.revision, step, name, ref, value))
        return Argument(name, kind, Reference(ref, digest(json.dumps(value).encode())))

    steps = (
        Binding(pre_l, ()), Binding(pre_c, ()), Binding(cut_l, ()),
        Binding(upgrade, (
            Argument("source", Kind.COUNT, 11), Argument("target", Kind.COUNT, 14),
            protected(upgrade, "ledger_id", Kind.TOKEN, "ledger_id", ledger_id),
            protected(upgrade, "backup_sha256", Kind.DIGEST, "snapshot", snapshot),
        )),
        Binding(cut_c, ()),
        Binding(register, (
            Argument("provider_id", Kind.TOKEN, "example"), Argument("state", Kind.TOKEN, "present"),
            protected(register, "generation", Kind.COUNT, "generation", generation),
            protected(register, "manifest_sha256", Kind.DIGEST, "manifest", manifest),
        )),
        Binding(post_l, ()), Binding(post_c, ()),
    )
    # Controller custody is the pinned checkout in this sandbox, not the
    # consumer's analyzed tree. Compare installed bytes to that checkout.
    artifact_pins = json.loads((LAB / "controller-artifacts.json").read_bytes())
    artifacts = {
        CATALOG: ((ENGINE / "galaxy.yml").read_bytes(), INSTALLED.read_bytes()),
        LEDGER: ((ENGINE / "galaxy.yml").read_bytes(), (ROOT / "owner_migration.py").read_bytes()),
    }
    packages = tuple(
        (pin, Package(artifact_pins["release"], artifact_pins[name]))
        for pin, name in ((CATALOG, "register"), (LEDGER, "migration"))
    )
    authority = Policy(release, attempt, packages, steps)
    descriptors = {
        CATALOG: (ROOT / "provider-catalog.v1.json").read_bytes(),
        LEDGER: (ROOT / "ledger-transition.v1.json").read_bytes(),
    }
    refs = json.loads((ROOT / "bound-references.json").read_bytes())
    references = {name: json.dumps(value).encode() for name, value in refs.items()}
    consumer = json.loads((ROOT / "bound-consumer.json").read_bytes())
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for name, data in consumer.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(data), encoding="utf-8")
        graph = scan(root)

    expected = check(graph)
    with patch("subprocess.Popen", side_effect=AssertionError("static comparison dispatched a process")):
        # A missing or previous-attempt reference must stop before mutation.
        for bad in (tuple(sources[:-1]), (replace(sources[0], attempt="old"), *sources[1:])):
            try:
                compare_bound(graph, authority, artifacts, descriptors, references, bad)
            except InvalidEffect as error:
                assert str(error) == "BIND003"
            else:
                raise AssertionError("unbound A5 evidence admitted")
            assert check(graph) == expected
        result = compare_bound(graph, authority, artifacts, descriptors, references, tuple(sources))
    assert result.policy_graph == expected
    assert "PHASE002" in {item.rule for item in expected.diagnostics}
    assert [item.write.contract.operation for item in result.pending] == [
        "upgrade_ledger", "register_provider"
    ]
    assert all(item.store.name == "ledger" for item in result.pending)
    assert all(item.outstanding == (Evidence.READBACK, Evidence.RECOVERY) for item in result.pending)
    print("A5 typed comparison passed; missing/stale evidence refused; runtime obligations retained", flush=True)
