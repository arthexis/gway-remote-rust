"""Exercise the real installed legacy broker and recovery unit in a disposable guest."""
import base64
import hashlib
import json
import os
from pathlib import Path
import runpy
import socket
import subprocess
import time

ROOT = Path("/var/lib/gway-listener-reboot")
APP = "gway-remote-rust-pilot"
RECOVERY_UNIT = f"{APP}-recovery.service"
CONFIG = Path("/etc") / APP
CONTROL = Path("/var/lib") / f"{APP}-quality"
LEDGER = Path("/var/lib") / APP / "ledger.sqlite"
RECOVERY = f"/usr/libexec/{APP}-quality-recovery"
INSTALLER = f"/usr/libexec/{APP}-quality"
CANDIDATE_IP = "10.254.99.7"
PORT = 24004
NODE = "gway-987654321"
REQUEST = "5" * 32
SSH_USER = "gway-rust-pilot-ssh"
WORK_USER = "gway-rust-pilot-work"
PHASE = ROOT / "phase.json"


def run(*args):
    subprocess.run(args, check=True, timeout=40)


def get(*args):
    return subprocess.check_output(args, timeout=20)


def digest(path):
    with path.open("rb") as content:
        return hashlib.file_digest(content, "sha256").hexdigest()


def result(operation, **fields):
    args = ["ssh", "-F", "/dev/null", "-oBatchMode=yes", "-oStrictHostKeyChecking=yes",
            f"-oUserKnownHostsFile={ROOT}/known_hosts", "-i", str(ROOT / "client"),
            "-p", str(PORT), f"{SSH_USER}@{CANDIDATE_IP}"]
    request = json.dumps(dict(node=NODE, request_id=REQUEST, operation=operation, **fields))
    return json.loads(subprocess.check_output(args, input=request.encode(), timeout=8))


def first_boot(boot):
    import pwd

    revision = (ROOT / "revision").read_text().strip()
    CONFIG.mkdir(mode=0o755, exist_ok=True)
    run("systemctl", "enable", "--now", "ssh.service")
    assert Path("/run/sshd").is_dir()
    pin = Path("/etc/gway-mcp-providers/gway_remote_rust.deployment")
    pin.parent.mkdir(mode=0o755, exist_ok=True)
    checkout = f"/home/arthe/.local/share/gway-remote-rust/checkouts/{revision}"
    pin.write_text(json.dumps(dict(
        deployment=dict(schema=1, checkout=checkout, runner=checkout + "/quality-deploy",
                        revision=revision),
        sha256=digest(Path(INSTALLER)))))
    (CONTROL / "plan.json").write_text(json.dumps(dict(
        revision=revision, sha256=digest(CONTROL / "package.tar.gz"))))
    for user in (SSH_USER, WORK_USER):
        run("/usr/sbin/useradd", "--system", "--user-group", "--no-create-home",
            "--home-dir", "/nonexistent", "--shell",
            "/bin/sh" if user == SSH_USER else "/usr/sbin/nologin", user)
    run("/usr/bin/passwd", "-d", SSH_USER)
    run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(ROOT / "client"))
    run("ssh-keygen", "-q", "-t", "ed25519", "-N", "",
        "-f", str(CONFIG / "ssh_host_ed25519_key"))
    public = (CONFIG / "ssh_host_ed25519_key.pub").read_text().split()
    (ROOT / "known_hosts").write_text(f"[{CANDIDATE_IP}]:{PORT} {' '.join(public[:2])}\n")
    (CONFIG / "authorized_keys").write_bytes((ROOT / "client.pub").read_bytes())
    (CONFIG / "sshd_config").write_text((ROOT / "sshd_config.example").read_text()
                                       .replace("@PILOT_LISTEN_ADDRESS@", CANDIDATE_IP)
                                       .replace("@PILOT_PORT@", str(PORT)))
    ssh = pwd.getpwnam(SSH_USER)
    worker = pwd.getpwnam(WORK_USER)
    broker = CONFIG / "broker.json"
    broker.touch(mode=0o600, exist_ok=False)
    broker.write_text(json.dumps(dict(
        node=NODE, address=CANDIDATE_IP,
        host_key_sha256=hashlib.sha256(base64.b64decode(public[1])).hexdigest(),
        principal="1" * 24, ssh_uid=ssh.pw_uid, ssh_gid=ssh.pw_gid,
        workload_uid=worker.pw_uid, workload_gid=worker.pw_gid)))
    run("ip", "link", "set", "lo", "up")
    run("ip", "address", "add", CANDIDATE_IP + "/32", "dev", "lo")
    # Only the installer architecture selector is substituted. The guest
    # uses an actual native broker, unchanged service units and actual SSH.
    main = runpy.run_path(INSTALLER)["main"]
    main.__globals__["platform"].machine = lambda: "aarch64"

    def verify_native_fixture(binary):
        assert binary[:6] == b"\x7fELF\x02\x01" and binary[18:20] == b"\x3e\x00"

    main.__globals__["require_aarch64_binary"] = verify_native_fixture
    main(["--activate"])
    assert result("submit", command="exit 0")["status"] == "accepted"
    for _ in range(80):
        if result("result", cursor=0)["status"] == "succeeded":
            break
        time.sleep(0.05)
    else:
        raise AssertionError("baseline request did not complete")
    marker = CONFIG / "active.json"
    binding = json.loads((CONTROL / f"ledger-identity-{revision}.json").read_bytes())
    (CONTROL / "listener-recovery.json").write_text(json.dumps(dict(
        revision=revision, reservation="isolated-qemu-fixture", address=CANDIDATE_IP + "/32",
        interface="lo", ledger_id=binding["ledger_id"])))
    (CONTROL / "listener-recovery.json").chmod(0o600)
    dropin = Path(f"/etc/systemd/system/{APP}-ssh.service.d/40-recovery-loopback.conf")
    dropin.parent.mkdir()
    dropin.write_bytes((ROOT / "40-recovery-loopback.conf").read_bytes())
    run("systemctl", "enable", RECOVERY_UNIT)
    PHASE.write_text(json.dumps({"boot": boot, "receipt": digest(marker), "ledger": digest(LEDGER)}))
    run("sync")
    with open("/dev/ttyS0", "w") as console:
        console.write("GWAY_LISTENER_FIRST_BOOT_OK\n")
    run("systemctl", "reboot", "--no-block")


def external_ingress_probe():
    peer = "pilot-fixture"
    run("ip", "netns", "add", peer)
    try:
        run("ip", "link", "add", "pilot-host", "type", "veth", "peer", "name", "pilot-guest")
        run("ip", "link", "set", "pilot-guest", "netns", peer)
        run("ip", "address", "add", "198.18.4.1/30", "dev", "pilot-host")
        run("ip", "link", "set", "pilot-host", "up")
        run("ip", "-n", peer, "address", "add", "198.18.4.2/30", "dev", "pilot-guest")
        run("ip", "-n", peer, "link", "set", "pilot-guest", "up")
        run("ip", "-n", peer, "route", "add", CANDIDATE_IP + "/32", "via", "198.18.4.1")
        # A second listener on the same address calibrates the test path.
        with socket.socket() as control:
            control.bind((CANDIDATE_IP, 0))
            control.listen()
            run("ip", "netns", "exec", peer, "python3", "-c",
                "import socket,sys; socket.create_connection((sys.argv[1],int(sys.argv[2])),2).close()",
                CANDIDATE_IP, str(control.getsockname()[1]))
            script = """
import socket, sys
try:
    socket.create_connection((sys.argv[1], int(sys.argv[2])), 2).close()
except TimeoutError:
    pass
else:
    raise AssertionError("non-loopback ingress reached the pilot listener")
"""
            run("ip", "netns", "exec", peer, "python3", "-c", script, CANDIDATE_IP, str(PORT))
    finally:
        run("ip", "netns", "del", peer)


def second_boot(boot):
    state = json.loads(PHASE.read_bytes())
    assert boot != state["boot"]
    run("systemctl", "is-enabled", "--quiet", RECOVERY_UNIT)
    if subprocess.run(["systemctl", "is-active", "--quiet", RECOVERY_UNIT], timeout=5).returncode:
        run("journalctl", "-b", "--no-pager", "-n", "40", "-o", "cat",
            "-u", RECOVERY_UNIT, "-u", f"{APP}-ssh.service", "-u", f"{APP}.service")
        raise AssertionError("persistent listener recovery failed on the second boot")
    run("systemctl", "is-active", "--quiet", "gway-python-fixture.service")
    run("systemctl", "is-active", "--quiet", "ssh.service")
    assert digest(CONTROL / f"activation-{state['receipt']}.json") == state["receipt"]
    assert result("result", cursor=0)["status"] == "succeeded"
    run("nft", "list", "table", "ip", "gway_rust_pilot_004")
    run("systemctl", "reload", "nftables.service")
    assert b"gway_rust_pilot_004" not in get("nft", "list", "tables")
    assert result("result", cursor=0)["status"] == "succeeded"
    external_ingress_probe()
    try:
        run("systemctl", "restart", RECOVERY_UNIT)
    except subprocess.CalledProcessError:
        run("journalctl", "-b", "--no-pager", "-n", "50", "-o", "cat",
            "-u", RECOVERY_UNIT, "-u", f"{APP}-ssh.service", "-u", f"{APP}.service")
        raise
    run("nft", "list", "table", "ip", "gway_rust_pilot_004")
    assert result("result", cursor=0)["status"] == "succeeded"
    run("systemctl", "disable", "--now", RECOVERY_UNIT)
    run(RECOVERY, "--rollback-listener-recovery")
    assert not get("ip", "-o", "-4", "address", "show", "to", CANDIDATE_IP + "/32")
    run("systemctl", "is-active", "--quiet", f"{APP}.service")
    assert digest(LEDGER) == state["ledger"]
    with open("/dev/ttyS0", "w") as console:
        console.write("GWAY_LISTENER_REBOOT_OK: new boot, firewall reload, local authenticated receipt, scoped rollback\n")
    run("systemctl", "poweroff", "--no-block")


if __name__ == "__main__":
    os.environ["PATH"] = "/usr/sbin:/usr/bin:/sbin:/bin"
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    if PHASE.exists():
        second_boot(boot)
    else:
        first_boot(boot)
