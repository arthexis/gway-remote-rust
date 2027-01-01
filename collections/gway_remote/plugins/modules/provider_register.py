"""Local R9b adapter. The installation owner supplies all policy inputs."""

import hashlib
import json
import os
import re
import selectors
import stat
import subprocess
import time
from pathlib import Path
from typing import Any

DOCUMENTATION = r"""
module: provider_register
short_description: Reconcile one local provider through a pinned R9b executable
description:
  - Requires a protected installation and an externally held publication fence.
  - Check mode predicts public catalog changes. Private evidence is checked on apply.
author: GWay Remote Rust contributors
options:
  binary:
    description: Absolute canonical CLI path from trusted owner policy.
    required: true
    type: path
  binary_sha256:
    description: Independently pinned CLI digest.
    required: true
    type: str
  ledger:
    description: Explicit absolute existing ledger path.
    required: true
    type: path
  source_id:
    description: Explicit provider identifier.
    required: true
    type: str
  generation:
    description: Approved current generation for compare and swap.
    required: true
    type: int
  state:
    description: Desired registration state.
    choices: [present, absent]
    required: true
    type: str
  manifest:
    description: Complete typed v1 mapping for registration only.
    type: dict
"""

EXAMPLES = r"""
- name: Check a generation-bound withdrawal
  gway.remote.provider_register:
    binary: /opt/gway/bin/gway-remote
    binary_sha256: "{{ owner_cli_digest }}"
    ledger: /var/lib/example/ledger.sqlite
    source_id: example
    state: absent
    generation: 3
  check_mode: true
  no_log: true
"""

HEX = r"[a-f0-9]{64}"


def require(condition: bool) -> None:
    if not condition:
        raise ValueError


def unique(items: list[tuple[str, object]]) -> dict[str, object]:
    result = dict(items)
    require(len(result) == len(items))
    return result


def encode(manifest: dict[str, Any], source: str) -> bytes:
    require(type(manifest["schema_version"]) is int and manifest["schema_version"] == 1)
    require(manifest["source_id"] == source)
    require(set(manifest) <= {"schema_version", "source_id", "revision", "tools", "transport"})
    if "revision" in manifest:
        require(bool(re.fullmatch("[a-f0-9]{40}", manifest["revision"])))
    transport = manifest["transport"]
    require(isinstance(transport, dict))
    require(set(transport) == {"type", "executable", "argv", "executable_sha256"})
    require(transport["type"] == "stdio")
    require(bool(re.fullmatch(HEX, transport["executable_sha256"])))
    args = transport["argv"]
    require(isinstance(args, list) and 1 <= len(args) <= 32)
    require(all(isinstance(arg, str) for arg in args))
    require(args[0] == transport["executable"] and args[0].startswith("/"))
    require("releases" not in Path(args[0]).parts and ".." not in Path(args[0]).parts)
    tools = manifest["tools"]
    require(isinstance(tools, list) and len(tools) <= 64)
    for tool in tools:
        require(isinstance(tool, dict))
        require(isinstance(tool["name"], str) and isinstance(tool["description"], str))
        require(isinstance(tool["inputSchema"], dict))
    # Canonicalization, schema subset, path custody and artifact checks belong to Rust.
    data = json.dumps(manifest, ensure_ascii=False, allow_nan=False).encode()
    require(len(data) <= 524288)
    return data


def exchange(child: subprocess.Popen[bytes], payload: bytes) -> bytes:
    assert child.stdin and child.stdout
    end = time.monotonic() + 20
    result = bytearray()
    with selectors.DefaultSelector() as poll:
        poll.register(child.stdout, selectors.EVENT_READ)
        if payload:
            poll.register(child.stdin, selectors.EVENT_WRITE)
        else:
            child.stdin.close()
        while True:
            events = poll.select(end - time.monotonic())
            require(bool(events) and time.monotonic() < end)
            for key, _ in events:
                if key.fileobj is child.stdin:
                    payload = payload[os.write(key.fd, payload[:4096]) :]
                    if not payload:
                        poll.unregister(child.stdin)
                        child.stdin.close()
                else:
                    block = os.read(key.fd, 4096)
                    if not block:
                        require(not payload and child.wait(timeout=2) == 0)
                        return bytes(result)
                    result.extend(block)
                    require(len(result) <= 8192)


class Registry:
    def __init__(self, params: dict[str, Any]):
        self.params = params
        self.pending = False

    def call(self, args: list[str], payload: bytes = b"") -> dict[str, Any]:
        path = Path(self.params["binary"])
        require(path.resolve(strict=True) == path)
        info = path.stat()
        require(stat.S_ISREG(info.st_mode) and not info.st_mode & 0o6022)
        require(info.st_uid in (0, os.geteuid()))
        with path.open("rb") as binary:
            actual = hashlib.file_digest(binary, "sha256").hexdigest()
            require(actual == self.params["binary_sha256"])
            fd = binary.fileno()
            with subprocess.Popen(
                [str(path), "provider", *args, "-j"],
                executable=f"/proc/self/fd/{fd}",
                pass_fds=(fd,),
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                env={},
                cwd="/",
            ) as child:
                try:
                    raw = exchange(child, payload)
                finally:
                    if child.poll() is None:
                        child.kill()
        result: dict[str, Any] = json.loads(raw, object_pairs_hook=unique)
        require(isinstance(result, dict) and result["source_id"] == self.params["source_id"])
        return result

    def head(self, data: dict[str, Any], status: str) -> tuple[int, str | None]:
        fields = {"status", "source_id", "generation", "active", "manifest_sha256", "changed"}
        require(set(data) == fields)
        require(data["status"] == status and type(data["changed"]) is bool)
        generation = data["generation"]
        require(type(generation) is int and 0 <= generation < 2**63)
        digest = data["manifest_sha256"]
        require(data["active"] is (digest is not None))
        if digest is not None:
            require(generation > 0 and bool(re.fullmatch(HEX, digest)))
        return generation, digest

    def status(self) -> tuple[int, str | None]:
        args = ["status", self.params["source_id"], "--ledger", self.params["ledger"], "-M"]
        data = self.call(args)
        require(data["changed"] is False)
        return self.head(data, "status")

    def run(self, check: bool) -> dict[str, object]:
        require(not self.pending)
        p = self.params
        require(os.geteuid() != 0)
        source = p["source_id"]
        require(bool(re.fullmatch("[a-z](?![a-z0-9_]*__)[a-z0-9_]{0,38}[a-z0-9]", source)))
        require(Path(p["ledger"]).resolve(strict=True) == Path(p["ledger"]))
        generation = p["generation"]
        require(type(generation) is int and 0 <= generation < 2**63)
        present = p["state"] == "present"
        require(present or p["state"] == "absent")
        payload = b""
        target: str | None = None
        if present:
            require(isinstance(p["manifest"], dict))
            payload = encode(p["manifest"], source)
            validated = self.call(["validate", "-", "-M"], payload)
            require(validated["status"] == "validated" and validated["changed"] is False)
            require(validated["artifact_verified"] is True)
            target = validated["manifest_sha256"]
            require(isinstance(target, str) and bool(re.fullmatch(HEX, target)))
        else:
            require(p.get("manifest") is None)
        before, active = self.status()
        changed = active != target
        require(before == generation or (not changed and before == generation + 1))
        if check:
            return dict(changed=changed, generation=before, state="predicted")
        operation, subject = ("register", "-") if present else ("unregister", source)
        self.pending = True
        result = self.call(
            [operation, subject, "--ledger", p["ledger"], "--if-generation", str(generation)],
            payload,
        )
        expected = (before + int(changed), target)
        require(result["changed"] is changed)
        require(self.head(result, "registered" if present else "withdrawn") == expected)
        require(self.status() == expected)
        self.pending = False
        return dict(changed=changed, generation=expected[0], state=p["state"])


def main() -> None:
    from ansible.module_utils.basic import AnsibleModule  # type: ignore[import-untyped]

    module = AnsibleModule(
        argument_spec=dict(
            binary=dict(type="path", required=True),
            binary_sha256=dict(type="str", required=True),
            ledger=dict(type="path", required=True),
            generation=dict(type="raw", required=True),
            source_id=dict(type="str", required=True),
            state=dict(type="str", choices=["present", "absent"], required=True),
            manifest=dict(type="raw", no_log=True),
        ),
        supports_check_mode=True,
    )
    registry = Registry(module.params)
    try:
        result = registry.run(module.check_mode)
    except (
        OSError,
        LookupError,
        TypeError,
        ValueError,
        RuntimeError,
        OverflowError,
        subprocess.SubprocessError,
    ):
        module.fail_json(
            changed=registry.pending,
            state="unknown" if registry.pending else "blocked",
            msg="Provider operation refused. Inspect local status before retry.",
        )
        return
    module.exit_json(**result)


if __name__ == "__main__":
    main()
