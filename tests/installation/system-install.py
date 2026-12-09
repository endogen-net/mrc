#!/usr/bin/env python3
"""Check the native system installer with a packed Wizard."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]


def executable(path, body):
    path.write_text(body)
    path.chmod(0o755)


def check_bundle(bundle, root):
    # PATH contains only test doubles. Neither sudo nor install can reach the real system.
    commands = root / "commands"
    commands.mkdir()
    capture = root / "captured"
    executable(commands / "sudo", f"#!{sys.executable}\n" + '''
import os, sys
from pathlib import Path
assert sys.argv[1] == "install"
Path(os.environ["SUDO_CALLED"]).touch()
os.execv(str(Path(__file__).with_name("install")), sys.argv[1:])
''')
    executable(commands / "install", f"#!{sys.executable}\n" + '''
import filecmp, os, sys
from pathlib import Path
args = sys.argv[1:]
assert args[:10] == ["-D", "-o", "root", "-g", "root", "-m", "0755", "-t", "/usr/local/bin", "--"], args
files = {Path(p).name: Path(p) for p in args[10:]}
assert {"mrc-cli", "mrcd", "mrc-broker", "mrc-gateway", "mrc-wizard"} <= files.keys()
assert all(p.is_file() and p.is_relative_to(Path(os.environ["TMPDIR"])) for p in files.values())
assert not filecmp.cmp(files["mrc-wizard"], os.environ["BUNDLE"], shallow=False)
Path(os.environ["CAPTURE"]).touch()
sys.exit(int(os.environ.get("INSTALL_RESULT", "0")))
''')
    tmp = root / "stage"
    tmp.mkdir()
    cfg = root / "config"
    entry = cfg / "mrc/environments/ordinary/config.yaml"
    registry = cfg / "mrc/environments.yaml"
    entry.parent.mkdir(parents=True)
    custom = root / "custom ordinary entry.yaml"
    ordinary = {"paths": {key: str(root / key) for key in ("config", "runtime_profile_dir", "tool_profile_dir")}}
    custom.write_text(json.dumps(ordinary))
    binding = {"default": "bunny", "environments": {
        "ordinary": {"config": str(custom), "launcher": "/opt/mrc/custom-launcher"},
        "bunny": {"config": "/cfg/bunny.yaml", "launcher": "/opt/bunny"},
    }}
    registry.write_text(json.dumps(binding))
    original = registry.read_bytes()
    malformed = b"paths: [\n"
    entry.write_bytes(malformed)
    sudo_called = root / "elevation"
    env = dict(os.environ, TMPDIR=str(tmp), PATH=str(commands), HOME=str(root),
               XDG_CONFIG_HOME=str(cfg), XDG_STATE_HOME=str(root / "state"), XDG_DATA_HOME=str(root / "data"),
               CAPTURE=str(capture), SUDO_CALLED=str(sudo_called), BUNDLE=str(bundle))
    env.pop("INSTALL_RESULT", None)

    # A missing entry under a dangling directory symlink cannot be created,
    # even as root. A working bin directory must survive that error intact.
    local_config = root / "local-registration"
    blocked = root / "missing-parent"
    blocked.symlink_to(root / "absent", target_is_directory=True)
    selected = blocked / "ordinary.yaml"
    bin_dir = root / "local-bin"
    bin_dir.mkdir()
    existing = bin_dir / "mrc-cli"
    existing.write_bytes(b"installed client")
    inode = existing.stat().st_ino
    failed = subprocess.run([bundle, "--install-ordinary", "--ordinary-config-path", selected,
                             "--bindir", bin_dir], env={**env, "XDG_CONFIG_HOME": str(local_config)},
                            capture_output=True, text=True, timeout=60)
    assert failed.returncode != 0 and f"Cannot resolve retained file {selected}" in failed.stderr, failed
    assert list(bin_dir.iterdir()) == [existing]
    assert existing.read_bytes() == b"installed client" and existing.stat().st_ino == inode
    assert not selected.exists() and not (local_config / "mrc/environments.yaml").exists()

    def refresh(directory, *flags):
        return subprocess.run([bundle, "--install-ordinary", "--binaries-only", "--bindir", directory, *flags],
                              env=env, capture_output=True, text=True, timeout=60)

    # Only the registered entry names these retained roots. Give the conventional
    # entry valid, different roots so consulting it would allow the copy.
    protected = root / "runtime_profile_dir" / "component-bin"
    protected.mkdir(parents=True)
    sentinel = protected / "mrc-cli"
    sentinel.write_bytes(b"retained contents")
    entry.write_text(json.dumps({"paths": {k: str(root / "unrelated" / k) for k in ordinary["paths"]}}))
    denied = refresh(protected)
    assert denied.returncode and "Binary directory overlaps retained files" in denied.stderr, denied
    assert list(protected.iterdir()) == [sentinel] and sentinel.read_bytes() == b"retained contents"
    assert registry.read_bytes() == original
    allowed_dir = root / "refresh-bin"
    allowed = refresh(allowed_dir)
    assert allowed.returncode == 0 and (allowed_dir / "mrc-cli").is_file(), allowed
    assert registry.read_bytes() == original and json.loads(custom.read_text()) == ordinary

    custom.unlink()
    missing = refresh(bin_dir)
    assert missing.returncode and str(custom) in missing.stderr, missing
    assert existing.read_bytes() == b"installed client" and not custom.exists()
    custom.write_text(json.dumps(ordinary))
    registry.write_bytes(malformed)
    denied = refresh(bin_dir)
    assert denied.returncode and str(registry) in denied.stderr, denied
    assert existing.read_bytes() == b"installed client"
    repaired = refresh(bin_dir, "--ordinary-config-path", custom)
    assert repaired.returncode == 0, repaired
    assert (bin_dir / "mrcd").is_file() and registry.read_bytes() == malformed
    registry.write_bytes(original)
    entry.write_bytes(malformed)

    # mrcd sorts after mrc-cli. A late collision must preserve the earlier binary too.
    destination = root / "file-collisions"
    destination.mkdir()
    first = destination / "mrc-cli"
    first.write_bytes(b"previous client")
    protected = destination / "mrcd"
    before_inode = first.stat().st_ino
    local_env = {**env, "XDG_CONFIG_HOME": str(local_config)}
    protected.mkdir()
    marker = protected / "keep"
    marker.write_bytes(b"directory contents")
    for flags in ([], ["--binaries-only"]):
        result = subprocess.run([bundle, "--install-ordinary", "--bindir", destination,
                                 "--ordinary-config-path", custom, *flags], env=local_env,
                                capture_output=True, text=True, timeout=60)
        assert result.returncode and f"Binary destination is a directory: {protected}" in result.stderr, result
        assert first.stat().st_ino == before_inode and first.read_bytes() == b"previous client"
        assert marker.read_bytes() == b"directory contents" and set(destination.iterdir()) == {first, protected}
        assert not (local_config / "mrc/environments.yaml").exists()
    marker.unlink()
    protected.rmdir()

    for protect_preferences in (False, True):
        selected_entry = protected
        contents = json.dumps(ordinary)
        if protect_preferences:
            selected_entry = root / "per-user.yaml"
            alias = root / "preferences.yaml"
            alias.symlink_to(protected)
            selected_entry.write_text(json.dumps({"paths": {**ordinary["paths"], "cli_preferences": str(alias)}}))
            contents = "{}"
        protected.write_text(contents)
        for flags in ([], ["--binaries-only"]):
            result = subprocess.run([bundle, "--install-ordinary", "--bindir", destination,
                                     "--ordinary-config-path", selected_entry, *flags], env=local_env,
                                    capture_output=True, text=True, timeout=60)
            assert result.returncode and "overlaps retained file" in result.stderr, result
            assert str(protected) in result.stderr
            assert first.stat().st_ino == before_inode and first.read_bytes() == b"previous client"
            assert protected.read_text() == contents and set(destination.iterdir()) == {first, protected}
            assert not (local_config / "mrc/environments.yaml").exists()

    # A file beside the executables with a different name is a valid retained preference.
    protected.unlink()
    adjacent = destination / "preferences.yaml"
    adjacent.write_text("{}")
    selected_entry.write_text(json.dumps({"paths": {**ordinary["paths"], "cli_preferences": str(adjacent)}}))
    result = refresh(destination, "--ordinary-config-path", selected_entry)
    assert result.returncode == 0 and protected.is_file() and adjacent.read_text() == "{}", result

    def run(*args, success=True, copied=True, extra=None):
        capture.unlink(missing_ok=True)
        sudo_called.unlink(missing_ok=True)
        result = subprocess.run([bundle, "--install-ordinary", "--system-wide", *args],
                                env={**env, **(extra or {})}, capture_output=True, text=True, timeout=60)
        assert (result.returncode == 0) == success, (result.stdout, result.stderr)
        assert capture.exists() == copied
        assert not sudo_called.exists()
        assert not list(tmp.iterdir()), list(tmp.iterdir())
        return result

    if os.geteuid() != 0:
        result = run(success=False, copied=False)
        assert "operator-run install" in result.stderr
        assert not sudo_called.exists() and registry.read_bytes() == original
        print("PASS system install requested no elevation and preserved the personal registry")
        return
    run()
    assert registry.read_bytes() == original and entry.read_bytes() == malformed
    assert json.loads(custom.read_text()) == ordinary
    registry.write_bytes(malformed)
    run("--binaries-only")
    assert registry.read_bytes() == entry.read_bytes() == malformed
    run()
    run(success=False, extra={"INSTALL_RESULT": "19"})
    assert registry.read_bytes() == entry.read_bytes() == malformed
    print("PASS root publication ignores personal config and reports install failure")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--bundle", type=Path, help="bundle built with the updated Wizard")
    mode.add_argument("--packer", type=Path, help="wizard-pack with sibling Wizard binaries")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        bundle = args.bundle
        if args.packer:
            component_dir = root / "fixture-binaries"
            component_dir.mkdir()
            names = ["mrcd", "mrc-cli", "mrc-broker", "mrc-gateway", "mrc-wizard"]
            for name in names:
                executable(component_dir / name, "#!/bin/sh\nexit 1\n")
            bundle = root / "mrc-witch"
            subprocess.run([args.packer.resolve(strict=True), component_dir, bundle, *names], check=True)
        if bundle:
            check_bundle(bundle.resolve(strict=True), root)
