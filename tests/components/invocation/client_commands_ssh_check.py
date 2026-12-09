#!/usr/bin/env python3
"""Run the independent State discovery/query regression through private loopback SSH.

Uses source-built binaries and synthetic SSH keys only; no MRC services or model.
Retains bounded test/sshd logs and a verdict under the printed private evidence path.
"""
import argparse
import json
import os
from pathlib import Path
import pwd
import shutil
import socket
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state-bin", type=Path, required=True)
    parser.add_argument("--cli-commands", action="store_true",
                        help="also exercise the generic CLI client locally and over SSH")
    parser.add_argument("--goal-bin", type=Path,
                        help="also exercise existing Goal aliases through the generic CLI client")
    args = parser.parse_args()
    binary = args.state_bin.resolve(strict=True)
    root = Path(__file__).resolve().parents[3] / 'components'
    evidence = Path(tempfile.mkdtemp(prefix="mrc-client-query-ssh-"))
    evidence.chmod(0o700)
    print(f"Evidence: {evidence}", flush=True)
    sshd = shutil.which("sshd")
    ssh = shutil.which("ssh")
    keygen = shutil.which("ssh-keygen")
    cargo = shutil.which("cargo")
    if not all((sshd, ssh, keygen, cargo)):
        raise RuntimeError("sshd, ssh, ssh-keygen and cargo must be explicitly available")
    for name in ("host", "identity"):
        subprocess.run([keygen, "-q", "-t", "ed25519", "-N", "", "-f", str(evidence / name)], check=True, timeout=10)
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    user = pwd.getpwuid(os.geteuid()).pw_name
    server_config = evidence / "sshd_config"
    server_config.write_text(f"""Port {port}
ListenAddress 127.0.0.1
HostKey {evidence / 'host'}
PidFile {evidence / 'sshd.pid'}
AuthorizedKeysFile {evidence / 'identity.pub'}
StrictModes no
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin yes
UsePAM no
LogLevel ERROR
""")
    client_config = evidence / "ssh_config"
    client_config.write_text(f"""Host query-test
 HostName 127.0.0.1
 Port {port}
 User {user}
 IdentityFile {evidence / 'identity'}
 IdentitiesOnly yes
 BatchMode yes
 StrictHostKeyChecking yes
 UserKnownHostsFile {evidence / 'known_hosts'}
 ConnectTimeout 5
""")
    host_public = (evidence / "host.pub").read_text().split()
    (evidence / "known_hosts").write_text(f"[127.0.0.1]:{port} {' '.join(host_public[:2])}\n")
    verdict = {"scenario": "independent-state-query-loopback-ssh", "passed": False}
    with (evidence / "sshd.log").open("wb") as log:
        server = subprocess.Popen([sshd, "-D", "-e", "-f", str(server_config)], stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 5
            while True:
                if server.poll() is not None:
                    raise RuntimeError("private sshd exited; see sshd.log")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                        break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise RuntimeError("private sshd did not become reachable")
                    time.sleep(0.05)
            env = os.environ.copy()
            env.pop("MRC_ERROR_SOCKET", None)
            env.pop("MRC_ERROR_UPSTREAM", None)
            env["MRC_TEST_STATE_BIN"] = str(binary)
            env["MRC_TEST_STATE_CLIENT"] = json.dumps({"command": str(binary), "args": ["invoke"],
                "ssh": {"ssh_binary": ssh, "config_file": str(client_config), "destination": "query-test"}})
            with (evidence / "test.stdout").open("wb") as out, (evidence / "test.stderr").open("wb") as err:
                result = subprocess.run([cargo, "test", "--manifest-path", str(root / "invocation/Cargo.toml"),
                    "--test", "client_commands", "real_state", "--", "--ignored", "--nocapture"],
                    env=env, cwd=root, stdout=out, stderr=err, timeout=120)
            verdict["test_exit_code"] = result.returncode
            if result.returncode:
                raise RuntimeError("State discovery/query regression failed; see test logs")
            if args.cli_commands:
                for mode in ("local", "ssh"):
                    selected_env = env.copy()
                    if mode == "local":
                        selected_env.pop("MRC_TEST_STATE_CLIENT", None)
                    with (evidence / f"cli-{mode}.log").open("wb") as out:
                        result = subprocess.run([cargo, "test", "--locked", "--manifest-path", str(root / "cli/Cargo.toml"),
                            "--test", "component_commands", "real_state_discovered_queries", "--", "--ignored", "--nocapture"],
                            env=selected_env, cwd=root, stdout=out, stderr=subprocess.STDOUT, timeout=120)
                    verdict[f"cli_{mode}_exit_code"] = result.returncode
                    if result.returncode:
                        raise RuntimeError(f"CLI {mode} discovered-query regression failed; see cli-{mode}.log")
                    with (evidence / f"cli-alias-{mode}.log").open("wb") as out:
                        result = subprocess.run([cargo, "test", "--locked", "--manifest-path", str(root / "cli/Cargo.toml"),
                            "--test", "reattachment", "real_state_existing_history_alias", "--", "--ignored", "--nocapture"],
                            env=selected_env, cwd=root, stdout=out, stderr=subprocess.STDOUT, timeout=120)
                    verdict[f"cli_alias_{mode}_exit_code"] = result.returncode
                    if result.returncode:
                        raise RuntimeError(f"CLI {mode} history alias failed; see cli-alias-{mode}.log")
            if args.goal_bin:
                goal_binary = args.goal_bin.resolve(strict=True)
                for mode in ("local", "ssh"):
                    selected_env = env.copy()
                    selected_env["MRC_TEST_GOAL_BIN"] = str(goal_binary)
                    selected_env.pop("MRC_TEST_GOAL_CLIENT", None)
                    if mode == "ssh":
                        address = json.loads(env["MRC_TEST_STATE_CLIENT"])
                        address["command"] = str(goal_binary)
                        selected_env["MRC_TEST_GOAL_CLIENT"] = json.dumps(address)
                    with (evidence / f"goal-{mode}.log").open("wb") as out:
                        result = subprocess.run([cargo, "test", "--locked", "--manifest-path", str(root / "cli/Cargo.toml"),
                            "--test", "component_commands", "real_goal_existing_alias", "--", "--ignored", "--nocapture"],
                            env=selected_env, cwd=root, stdout=out, stderr=subprocess.STDOUT, timeout=120)
                    verdict[f"goal_{mode}_exit_code"] = result.returncode
                    if result.returncode:
                        raise RuntimeError(f"Goal {mode} adapter regression failed; see goal-{mode}.log")
            verdict["passed"] = True
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=5)
            verdict["sshd_settled"] = server.poll() is not None
            (evidence / "verdict.json").write_text(json.dumps(verdict, indent=2) + "\n")
    print(json.dumps(verdict), flush=True)


if __name__ == "__main__":
    main()
