"""A5 offline acceptance only. No inventory, provider invocation or daemon."""

import hashlib
import json
import os
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
from contextlib import closing
from pathlib import Path

LAB = Path("/lab")
CLI = LAB / "gway-remote"
HOME = LAB / "owner"
DB = HOME / "legacy/ledger.sqlite"
BACKUP = HOME / "snapshot/ledger.sqlite"
ENTRY = LAB / "current/bin/example"
PROJECT = LAB / "ansibler"


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def sync(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def save(path, data):
    with path.open("xb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
    sync(path.parent)


def claim(name, facts):
    directory = HOME / name
    directory.mkdir(0o700)
    sync(HOME)
    save(directory / "pending", json.dumps(facts, sort_keys=True).encode())
    return directory


def inspect(path, version):
    for suffix in ("-wal", "-shm", "-journal"):
        assert not os.path.lexists(str(path) + suffix)
    with closing(
        sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)
    ) as db:
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert db.execute("PRAGMA foreign_key_check").fetchall() == []
        assert db.execute("PRAGMA user_version").fetchone() == (version,)
        return tuple(
            db.execute(f"SELECT * FROM {table} ORDER BY 1,2").fetchall()
            for table in (
                "ledger_identity",
                "requests",
                "request_events",
                "linux_private_output",
            )
        )


def play(relative, variables, check=False):
    task = {"ansible.builtin.import_tasks": str(PROJECT / "ansible" / relative)}
    run_task(task, variables, check)


def run_task(task, variables, check=False, changed=1):
    config = dict(
        hosts="localhost",
        connection="local",
        gather_facts=False,
        vars=variables,
        tasks=[task],
    )
    Path("test.json").write_text(json.dumps([config]))
    cmd = ["ansible-playbook", "-i", "localhost,", "test.json"]
    if check:
        cmd.append("--check")
    result = subprocess.run(cmd, text=True, stdout=subprocess.PIPE, timeout=80)
    out = result.stdout
    if result.returncode:
        print(out[-1200:], flush=True)
        result.check_returncode()
    assert f"changed={changed}" in out


def install_local_collection(source, namespace, name):
    """Trust the pinned source's Galaxy version, never a stale archive name."""
    import yaml

    metadata = yaml.safe_load((source / "galaxy.yml").read_text())
    assert metadata["namespace"] == namespace and metadata["name"] == name
    version = metadata["version"]
    assert isinstance(version, str) and re.fullmatch(r"[0-9]+[.][0-9]+[.][0-9]+", version)
    with tempfile.TemporaryDirectory(dir=HOME) as temporary:
        directory = Path(temporary)
        subprocess.run(
            ["ansible-galaxy", "collection", "build", str(source),
             "--output-path", str(directory)],
            check=True,
        )
        artifact = directory / f"{namespace}-{name}-{version}.tar.gz"
        assert list(directory.iterdir()) == [artifact]
        assert artifact.is_file() and not artifact.is_symlink()
        subprocess.run(
            ["ansible-galaxy", "collection", "install", str(artifact),
             "--offline", "-p", HOME], check=True,
        )
        print(f"Verified local collection {namespace}.{name} {version}", flush=True)


def prepare(connected, owned=False):
    Path("seed-project").mkdir()
    subprocess.run(
        [
            "ansibler",
            "init",
            "seed-project",
            "--template",
            "consumer-v1",
            "--provider",
            "remote_rust",
            "--write",
            "-j",
        ],
        check=True,
    )
    assert (
        Path("seed-project/deploy.sh").read_bytes()
        == (PROJECT / "deploy.sh").read_bytes()
    )
    subprocess.run(["ansibler", "check", "seed-project/ansible", "--json"], check=True)
    report = subprocess.run(
        ["ansibler", "check", PROJECT / "ansible", "--json"],
        capture_output=True,
        text=True,
    )
    errors = {
        (d["rule"], d["span"]["path"], d["span"]["line"])
        for d in json.loads(report.stdout)["diagnostics"]
        if d["level"] == "error"
    }
    migration = "migrations/r9c/ledger/main.yml"
    expected = {
        ("PHASE002", "hooks/cut/tasks/main.yml", 3),
        ("PHASE002", migration, 3),
        ("PHASE003", migration, 21),
        ("PHASE003", migration, 22),
    }
    assert report.returncode == 1 and errors == expected, (report.returncode, errors)
    print("A5 static deployment refused", sorted(errors), flush=True)
    install_local_collection(LAB / "engine/extensions/gway", "ansibler", "gway")
    if owned:
        source = LAB / "remote-owned-provider"
        install_local_collection(source, "gway", "remote")
        installed = HOME / "ansible_collections/gway/remote/plugins/modules/provider_register.py"
        assert sha(installed) == sha(source / "plugins/modules/provider_register.py")
    fresh = HOME / "fresh"
    fresh.mkdir(0o700)
    assert (
        json.loads(
            subprocess.check_output(
                [CLI, "provider", "init", "--ledger", fresh / "db", "-j"]
            )
        )["changed"]
        is True
    )
    inspect(fresh / "db", 14)
    subprocess.run(
        [LAB / "seed", "--ignored", "--exact", "seed_ansibler_ledger"], check=True
    )
    rows = inspect(DB, 11)
    assert all(rows) and len(rows[2]) == 2
    BACKUP.parent.mkdir(0o700)
    sync(HOME)
    save(BACKUP, DB.read_bytes())
    assert BACKUP.stat().st_mode & 0o7777 == 0o600
    assert inspect(BACKUP, 11) == rows
    baseline = dict(baseline_id=rows[0][0][1], baseline_digest=sha(DB))
    cut = claim("upgrade", baseline)
    if connected:
        from bound import compare
        from owner_migration import apply

        _, observed = facts(0)
        before = sha(DB)
        compare("a5_initial", baseline["baseline_id"], baseline["baseline_digest"], 0, observed["manifest"])
        assert sha(DB) == sha(BACKUP) == before
        assert inspect(DB, 11) == inspect(BACKUP, 11) == rows
        save(cut / "binding", json.dumps(observed, sort_keys=True).encode())
        apply(baseline["baseline_id"], baseline["baseline_digest"])
    else:
        play("migrations/r9c/ledger/main.yml", baseline)
    assert inspect(DB, 14) == rows and sha(BACKUP) == baseline["baseline_digest"]
    sync(DB)
    sync(DB.parent)
    save(cut / "verified", sha(DB).encode())
    print("A5 fresh 14 and 11 -> 14, receipt and output retained", flush=True)


def cli(*args, data=b""):
    return json.loads(
        subprocess.check_output([CLI, "provider", *args, "-j"], input=data, timeout=20)
    )


def facts(generation):
    manifest = dict(
        schema_version=1,
        source_id="example",
        transport=dict(
            type="stdio",
            executable=str(ENTRY),
            argv=[str(ENTRY)],
            executable_sha256=sha(ENTRY),
        ),
        tools=[
            dict(
                name="status",
                description="Synthetic metadata; never invoked",
                inputSchema={
                    "type": "object",
                    "properties": {
                        "labels": {"type": "object", "additionalProperties": {"type": "string"}},
                        "count": {"type": "integer", "minimum": 1, "maximum": 10, "default": 1},
                    },
                    "additionalProperties": False,
                },
                annotations={"readOnlyHint": True},
            )
        ],
    )
    checked = cli("validate", "-", "-M", data=json.dumps(manifest).encode())
    assert checked["artifact_verified"] is True
    info = ENTRY.stat()
    evidence = dict(
        generation=generation + 1,
        manifest=checked["manifest_sha256"],
        cli=sha(CLI),
        inode=info.st_ino,
        device=info.st_dev,
        ctime=info.st_ctime_ns,
        alias=os.readlink(LAB / "current"),
        store=DB.stat().st_ino,
        backup=sha(BACKUP),
    )
    return manifest, evidence


def register(generation, connected=False, owned=False):
    manifest, evidence = facts(generation)
    params = dict(generation=generation, declaration=manifest, cli_digest=sha(CLI))
    task = "hooks/cut/main.yml"
    before = sha(DB)
    if owned:
        task = owned_task(generation, manifest, evidence["cli"])
        run_task(task, {}, True)
        assert before == sha(DB)
        claim(f"attempt-{generation}", evidence)
        run_task(task, {})
    elif connected:
        assert generation == 0 and (HOME / "upgrade/verified").is_file()
        assert evidence == json.loads((HOME / "upgrade/binding").read_bytes())
        assert inspect(DB, 14) == inspect(BACKUP, 11)
        task = {
            "ansibler.gway.provider_register": {
                "binary": str(CLI), "binary_sha256": evidence["cli"],
                "ledger": str(DB), "source_id": "example", "state": "present",
                "generation": generation, "manifest": manifest,
            },
            "no_log": True,
        }
        run_task(task, {}, True)
        assert before == sha(DB)
        claim("attempt-0", evidence)
        run_task(task, {})
    else:
        play(task, params, True)
        assert before == sha(DB)
        claim(f"attempt-{generation}", evidence)
        play(task, params)
    if generation == 1:
        os.kill(os.getpid(), signal.SIGKILL)


def owned_task(generation, manifest, cli_digest, state="present"):
    params = dict(
        binary=str(CLI), binary_sha256=cli_digest, ledger=str(DB),
        source_id="example", state=state, generation=generation,
    )
    if manifest is not None:
        params["manifest"] = manifest
    return {"gway.remote.provider_register": params, "no_log": True}


def verify_owned_retry(generation):
    manifest, evidence = facts(generation)
    before = sha(DB)
    task = owned_task(generation, manifest, evidence["cli"])
    run_task(task, {}, True, changed=0)
    run_task(task, {}, changed=0)
    assert before == sha(DB)


def verify_owned_withdrawal(generation):
    before = sha(DB)
    task = owned_task(generation, None, sha(CLI), "absent")
    run_task(task, {}, True)
    assert before == sha(DB)
    run_task(task, {})
    head = cli("status", "example", "--ledger", DB, "-M")
    assert head["generation"] == generation + 1 and not head["active"]
    assert cli("list", "--ledger", DB, "-M") == {
        "status": "listed", "providers": [], "changed": False
    }
    assert inspect(DB, 14) == inspect(BACKUP, 11)
    after = sha(DB)
    run_task(task, {}, changed=0)
    assert sha(DB) == after
    print("Remote-owned collection: withdrawal and repeat verified", flush=True)


def verify_product_descriptors():
    """Qualify exact product metadata in check mode only using an inert artifact."""
    products = LAB / "products"
    expected = [
        ("lcd_sound", [sys.executable, "-B", str(products / "lcd/gway/provider_descriptor.py")],
         {}, 2, 0, 2),
        ("repo", [sys.executable, "-B", "-m", "gway_repo.provider_descriptor"],
         {"PYTHONPATH": str(products / "repo")}, 29, 24, 5),
    ]
    before = sha(DB)
    catalog = cli("list", "--ledger", DB, "-M")
    assert catalog["providers"] == []
    for source, command, env, count, reads, executes in expected:
        raw = subprocess.check_output(command, env={**os.environ, **env}, timeout=15)
        declaration = json.loads(raw)
        assert declaration.pop("kind") == "provider_tool_descriptor"
        assert declaration["source_id"] == source
        assert len(declaration["tools"]) == count
        # Deliberately use the laboratory's inert entrypoint, not a product executable.
        declaration["transport"] = {
            "type": "stdio", "executable": str(ENTRY), "argv": [str(ENTRY)],
            "executable_sha256": sha(ENTRY),
        }
        checked = cli("validate", "-", "-M", data=json.dumps(declaration).encode())
        assert checked["artifact_verified"] and not checked["changed"]
        assert (checked["tools"], checked["read_tools"], checked["execute_tools"]) == (
            count, reads, executes
        )
        task = owned_task(0, declaration, sha(CLI))
        task["gway.remote.provider_register"]["source_id"] = source
        run_task(task, {}, True)
        assert sha(DB) == before
        assert cli("list", "--ledger", DB, "-M") == catalog
        print(f"Product metadata check only: {source} {count} tools; ledger unchanged", flush=True)


def recover(generation):
    state = HOME / f"attempt-{generation}"
    expected = json.loads((state / "pending").read_bytes())
    assert facts(generation)[1] == expected
    head = cli("status", "example", "--ledger", DB, "-M")
    assert head == dict(
        status="status",
        source_id="example",
        active=True,
        changed=False,
        generation=generation + 1,
        manifest_sha256=expected["manifest"],
    )
    before = sha(DB)
    manifest, _ = facts(generation)
    assert cli("list", "--ledger", DB, "-M") == {
        "status": "listed",
        "providers": [{"source_id": "example", "generation": generation + 1,
                       "tools": manifest["tools"]}],
        "changed": False,
    }
    assert sha(DB) == before
    assert inspect(DB, 14) == inspect(BACKUP, 11)
    assert (
        sha(BACKUP)
        == json.loads((HOME / "upgrade/pending").read_bytes())["baseline_digest"]
    )
    save(state / "verified", json.dumps(head, sort_keys=True).encode())
    print("A5 verified generation", generation + 1, flush=True)


def owner(step, connected, owned=False):
    os.umask(0o077)
    os.setgroups([])
    os.setgid(10001)
    os.setuid(10001)
    os.chdir(HOME)
    os.environ.update(HOME=str(HOME), ANSIBLE_COLLECTIONS_PATH=str(HOME))
    assert sha(CLI) == (LAB / "cli.sha256").read_text().strip()
    if step == 0:
        prepare(connected, owned)
    if step == 2:
        before = sha(DB)
        assert not Path("attempt-1/verified").exists()
        try:
            claim("attempt-1", {})
        except FileExistsError:
            pass
        else:
            raise AssertionError
        recover(1)
        assert before == sha(DB)
        if owned:
            verify_owned_retry(1)
        print("A5 recovered after SIGKILL without mutation", flush=True)
        return
    generation = (0, 1, None, 2)[step]
    register(generation, connected, owned)
    recover(generation)
    if owned:
        verify_owned_retry(generation)
        if step == 3:
            verify_owned_withdrawal(generation + 1)
            verify_product_descriptors()


def main(connected, owned=False):
    if not __debug__:
        raise RuntimeError("Assertions required")
    assert Path("/.dockerenv").exists() and os.geteuid() == 0 and not HOME.exists()
    HOME.mkdir(0o700)
    os.chown(HOME, 10001, 10001)
    for label, artifact in (("A", "false"), ("B", "true")):
        folder = LAB / label / "bin"
        folder.mkdir(parents=True)
        shutil.copy("/usr/bin/" + artifact, folder / "example")
    stages = ("A",) if connected else ("A", "B", None, "A")
    for step, label in enumerate(stages):
        if label:
            if step:
                assert (HOME / f"attempt-{0 if step == 1 else 1}/verified").is_file()
                if step == 3:
                    assert os.readlink(LAB / "previous") == label
                (LAB / "prior").symlink_to(os.readlink(LAB / "current"))
                os.replace(LAB / "prior", LAB / "previous")
            (LAB / "next").symlink_to(label)
            os.replace(LAB / "next", LAB / "current")
            sync(LAB)
        child = os.fork()
        if child == 0:
            owner(step, connected, owned)
            os._exit(0)
        assert os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]) == (
            -signal.SIGKILL if step == 1 else 0
        )
    if owned:
        print("B1c1 Remote-owned collection: real Rust CLI, migration, retry and recovery passed")
    elif connected:
        print("A5 typed laboratory passed: verified migration before registration and independent readback")
    else:
        print("A5 PASS rollback by new generation without ledger rewind")


if __name__ == "__main__":
    assert sys.argv[1:] in ([], ["--typed-lab"], ["--owned-provider-lab"])
    connected = sys.argv[1:] == ["--typed-lab"]
    owned = sys.argv[1:] == ["--owned-provider-lab"]
    if connected:
        sys.path.insert(0, str(PROJECT / "effects"))
    main(connected, owned)
