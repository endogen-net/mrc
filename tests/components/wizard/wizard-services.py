"""Run with python3 tests/components/wizard/wizard-services.py /path/to/the/native/launcher."""
import json
import hashlib
import fcntl
import socket
import threading
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

launcher = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    env = dict(os.environ, HOME=directory, XDG_DATA_HOME=str(root/"d"),
               XDG_CONFIG_HOME=str(root/"c"), XDG_STATE_HOME=str(root/"s"),
               XDG_RUNTIME_DIR=str(root/"r"))
    env.pop("MRC_CLI_CONFIG_DIRECTORY", None)
    def run(flag):
        return subprocess.run([launcher, flag], env=env, capture_output=True,
                              text=True, check=True, timeout=25).stdout
    assert "Ordinary installation unavailable" in run("--ps")
    assert not list(root.iterdir())
    data = root/"d/mrc-wizard"
    bins = data/"runtime/bin"
    bins.mkdir(parents=True)
    def entry(path,config,state):
        path.parent.mkdir(parents=True,exist_ok=True)
        path.write_text(json.dumps({"paths":{"config":str(config),"data":str(state),"state":str(state)}}))
    entry(root/"c/mrc-wizard/config.yaml",root/"c/mrc-wizard",root/"s/mrc-wizard")
    host = bins/"mrcd"
    shutil.copy2("/bin/sh", host)
    def leased_child(args, **kwargs):
        # Only the child retains the shared lock, just like exec of Wizard CLI.
        with (data/"runtime.lock").open("a") as lease:
            fcntl.flock(lease, fcntl.LOCK_SH)
            return subprocess.Popen(args, pass_fds=(lease.fileno(),), **kwargs)
    private_socket = root/"s/mrc-wizard/host.sock"
    args = [host, "-c", "while :; do :; done", "fixture", "--socket", private_socket]
    with (data/"runtime.lock").open("a") as lease:
        private = leased_child(args)
        # Same image and arguments but neither a private lease nor a launch record.
        unrelated = subprocess.Popen(args)
        try:
            # Replacing the on-disk image leaves Linux's " (deleted)" exe link.
            replacement = bins/"replacement"
            shutil.copy2("/bin/sh", replacement)
            replacement.replace(host)
            assert str(private.pid) in run("--ps")
            assert str(unrelated.pid) not in run("--ps")
            run("--stop")
            private.wait(timeout=2)
            assert unrelated.poll() is None
            run("--stop")
            assert unrelated.poll() is None
        finally:
            for child in (private, unrelated):
                if child.poll() is None:
                    child.terminate()
                child.wait()
    # Exercise connected peer identity, protocol checks and stale socket handling on Linux.
    ordinary = root/"c/mrc"
    entry(ordinary/"config.yaml",ordinary,root/"os")
    endpoint = root/"ordinary.sock"
    (ordinary/"installation.json").write_text(json.dumps({
        "host": str(endpoint), "broker": str(root/"missing-broker.sock")
    }))
    live_sockets=True
    try:
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(str(endpoint))
    except PermissionError:
        live_sockets=False
        print("SKIP live socket checks: Unix sockets unavailable")
    else:
        with listener:
            listener.listen()
            listener.settimeout(8)
            def respond():
                conn, _ = listener.accept()
                with conn:
                    msg = json.loads(conn.makefile("rb").readline())
                    msg["reply"] = {"type": "status"}
                    conn.sendall(json.dumps(msg).encode() + b"\n")
            thread = threading.Thread(target=respond)
            thread.start()
            output = run("--ps").split("Ordinary MRC", 1)[1]
            thread.join()
            assert str(os.getpid()) in output and "responding" in output
            run("--stop")
        assert "connection refused" in run("--ps")
        private_socket.parent.mkdir(parents=True, exist_ok=True)
        endpoint.rename(private_socket)
        broker = root/"r/mrc-wizard/broker"
        broker.mkdir(parents=True)
        gate = root/"r/mrc-wizard/gate.sock"
        stale = [private_socket, broker/"control.sock", broker/"out-fixture.sock", gate]
        for path in stale[1:]:
            with socket.socket(socket.AF_UNIX) as sock:
                sock.bind(str(path))
        saved = [private_socket.parent/"history.sqlite", private_socket.parent/"host.log",
                 broker/"targets.json", broker/"lock", root/"c/mrc-wizard/auth.json"]
        for path in saved:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("retained fixture")
        assert "stopped, cleaned" in run("--stop")
        assert all(not p.exists() for p in stale)
        assert all(p.read_text() == "retained fixture" for p in saved)
        run("--stop")

        def refused_stop():
            result = subprocess.run([launcher, "--stop"], env=env,
                                    capture_output=True, text=True, timeout=25)
            assert result.returncode != 0, result.stdout
            return result

        # Arbitrary files/symlinks are not cleanup authority. Continue stopping
        # other services even if one private pathname cannot be cleaned.
        private_socket.write_text("not a socket")
        with socket.socket(socket.AF_UNIX) as sock:
            sock.bind(str(gate))
        refused_stop()
        assert private_socket.read_text() == "not a socket" and not gate.exists()
        private_socket.unlink()
        private_socket.symlink_to(saved[0])
        refused_stop()
        assert private_socket.is_symlink() and saved[0].exists()
        private_socket.unlink()

        # ECONNREFUSED during bind-before-listen is not a stale node.
        with socket.socket(socket.AF_UNIX) as sock:
            sock.bind(str(private_socket))
            assert "socket is still bound" in refused_stop().stdout
            assert private_socket.is_socket()
        run("--stop")
        # A live, unverified listener must neither be signalled nor unlinked.
        with socket.socket(socket.AF_UNIX) as sock:
            sock.bind(str(private_socket))
            sock.listen()
            assert "endpoint is still live" in refused_stop().stdout
            assert private_socket.is_socket()
        run("--stop")

        # A closed listener can leave accepted connections in /proc/net/unix.
        # Those connections must not make its filesystem node uncleanable.
        with socket.socket(socket.AF_UNIX) as listener, socket.socket(socket.AF_UNIX) as client:
            listener.bind(str(private_socket))
            listener.listen()
            client.connect(str(private_socket))
            accepted, _ = listener.accept()
            with accepted:
                listener.close()
                run("--stop")
                assert not private_socket.exists()

        # A verified service with a connected client is stopped and cleaned
        # without requiring that client to disconnect or release its lease.
        shutil.copy2(Path(sys.executable).resolve(), host)
        code = '''import socket, sys, time
s = socket.socket(socket.AF_UNIX)
s.bind(sys.argv[-1]); s.listen()
print("ready", flush=True)
conn, _ = s.accept()
print("connected", flush=True)
time.sleep(60)
'''
        with (data/"runtime.lock").open("a") as lease:
            child = leased_child([host, "-c", code, "--socket", private_socket],
                                 stdout=subprocess.PIPE, text=True)
            try:
                assert child.stdout.readline().strip() == "ready"
                with socket.socket(socket.AF_UNIX) as client:
                    client.connect(str(private_socket))
                    assert child.stdout.readline().strip() == "connected"
                    assert "stopped, cleaned" in run("--stop")
                    child.wait(timeout=2)
                    assert client.recv(1) == b""
                    assert not private_socket.exists()
            finally:
                if child.poll() is None:
                    child.kill()
                child.wait()
                child.stdout.close()

            # A stuck verified service is forced down through the same pidfd.
            code = '''import signal, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
print("ready", flush=True)
time.sleep(60)
'''
            child = leased_child([host, "-c", code, "--socket", private_socket],
                                 stdout=subprocess.PIPE, text=True)
            try:
                assert child.stdout.readline().strip() == "ready"
                run("--stop")
                child.wait(timeout=2)
                assert child.returncode == -9
            finally:
                if child.poll() is None:
                    child.kill()
                child.wait()
                child.stdout.close()
    # A disconnected CLI can retain the runtime lock after every service stops.
    # Cover native/deleted images and legacy interpreted clients together.
    cli = bins/"mrc-cli"
    shutil.copy2(Path(sys.executable).resolve(), cli)
    code = 'import time; print("ready", flush=True); time.sleep(60)'
    native = leased_child([cli, "-c", code], stdout=subprocess.PIPE, text=True)
    unrelated = subprocess.Popen([cli, "-c", code], stdout=subprocess.PIPE, text=True)
    legacy = data/"releases"/("a"*24)/"bin/mrc-cli"
    legacy.parent.mkdir(parents=True)
    legacy.write_text("#!"+sys.executable+"\n"+code+"\n")
    legacy.chmod(0o755)
    script = leased_child([legacy], stdout=subprocess.PIPE, text=True)
    try:
        for child in (native, unrelated, script):
            assert child.stdout.readline().strip() == "ready"
        replacement = bins/"replacement-cli"
        shutil.copy2(Path(sys.executable).resolve(), replacement)
        replacement.replace(cli)
        lock_path = data/"runtime.lock"
        inode = lock_path.stat().st_ino
        result = run("--stop")
        assert "clients and services stopped" in result and "runtime lease released" in result
        native.wait(timeout=2)
        script.wait(timeout=2)
        assert unrelated.poll() is None
        with lock_path.open("a") as lease:
            fcntl.flock(lease, fcntl.LOCK_EX | fcntl.LOCK_NB)
        assert lock_path.stat().st_ino == inode
        run("--stop")
        # Unknown lock holders are preserved, but cannot produce false success.
        with lock_path.open("a") as lease:
            fcntl.flock(lease, fcntl.LOCK_SH)
            result = subprocess.run([launcher, "--stop"], env=env,
                                    capture_output=True, text=True, timeout=25)
            assert result.returncode != 0 and "runtime lease still held" in result.stderr, (result.stdout, result.stderr)
            assert lock_path.stat().st_ino == inode
        run("--stop")
        if live_sockets:
            # Short aliases must not bypass bind-before-listen protection when the
            # kernel recorded the original (long) spelling of a socket pathname.
            with tempfile.TemporaryDirectory(prefix="r") as short_parent:
                state = private_socket.parent
                digest = hashlib.sha256(os.fsencode(data)+b"\0"+os.fsencode(state)).hexdigest()[:20]
                short = Path(short_parent)/f"mw{digest}"
                short.mkdir(mode=0o700)
                (short/"s").symlink_to(state, target_is_directory=True)
                broker = root/"r/mrc-wizard/broker"
                (short/"b").symlink_to(broker.parent, target_is_directory=True)
                record = state/"socket-paths.json"
                record.write_text(json.dumps(dict(directory=str(short), broker_data=str(broker))))
                record.chmod(0o600)
                with socket.socket(socket.AF_UNIX) as sock:
                    sock.bind(str(private_socket))
                    assert "socket is still bound" in refused_stop().stdout
                    assert private_socket.is_socket()
                with socket.socket(socket.AF_UNIX) as sock:
                    sock.bind(str(broker/"out-short.sock"))
                run("--stop")
                assert not private_socket.exists() and not (broker/"out-short.sock").exists()
                assert str(short/"b/broker/control.sock") in run("--ps")
                record.unlink()
    finally:
        for child in (native, unrelated, script):
            if child.poll() is None:
                child.kill()
            child.wait()
            child.stdout.close()
print("PASS inventory, private ownership, connected/disconnected clients, lease release, stale cleanup, safety, force stop, repeated stop")
