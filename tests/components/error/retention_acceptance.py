#!/usr/bin/env python3
"""Public process + AF_UNIX retention/retrieval checks using synthetic data only.
Usage: retention_acceptance.py /absolute/shared-target/debug
A failed socket preflight is BLOCKED, never PASS. No live profile or account is used.
"""
import base64
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import uuid

from error_chain import rpc
from runtime_chain import wait_socket, stop

INSTANCE = str(uuid.uuid4())


def encode(value):
    return json.dumps(value, separators=(",", ":")).encode() + b"\n"


def header(trace=None, **fields):
    value = dict(protocol="mrc-message", version=2, record="report",
                 report_id=str(uuid.uuid4()), instance_id=INSTANCE,
                 component="mrc-retention-fixture", component_version="1",
                 timestamp_ms=0, level="error", disposition="observation",
                 code="fixture_failed", message="Synthetic failure",
                 facts_version=1, facts={"native": {"message": "synthetic"}})
    if trace is not None:
        value["trace_id"] = trace
    value.update(fields)
    return value


def attachment(report, data, end=True):
    report["attachments"] = [dict(name="body", source="synthetic.response.body",
                                   media_type="application/octet-stream",
                                   representation="observed_bytes")]
    frames = [encode(report)]
    for offset in range(0, len(data), 32768):
        frames.append(encode(dict(protocol="mrc-message", version=2, record="evidence",
                                  report_id=report["report_id"], name="body", offset=offset,
                                  data_base64=base64.b64encode(data[offset:offset + 32768]).decode())))
    if end:
        frames.append(encode(dict(protocol="mrc-message", version=2, record="evidence_end",
                                  report_id=report["report_id"], name="body", bytes_emitted=len(data),
                                  sha256=hashlib.sha256(data).hexdigest(), source_complete=True,
                                  ended_by="eof", source_bytes_observed=len(data))))
    return b"".join(frames)


def read_all(path, operation, values):
    result = bytearray()
    while True:
        page = rpc(path, operation, dict(values, offset=len(result), length=7001))
        data = base64.b64decode(page["data_base64"], validate=True)
        if not data:
            return bytes(result)
        result.extend(data)


def main():
    binaries = Path(sys.argv[1]).resolve()
    for name in ["mrc-error", "mrc-observe"]:
        assert (binaries / name).is_file(), f"Build {name} first"
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM):
            pass
    except OSError as error:
        print(f"BLOCKED: AF_UNIX preflight: {error}", file=sys.stderr)
        return 77
    env = os.environ.copy()
    env.pop("MRC_ERROR_SOCKET", None)
    with tempfile.TemporaryDirectory(prefix="mrc-retention-acceptance-") as directory:
        root = Path(directory)
        path = root / "archive.sock"
        log = (root / "archive.stderr").open("wb")
        def start():
            process = subprocess.Popen([str(binaries / "mrc-error"), "serve", "--socket", str(path),
                                        "--directory", str(root / "store")], env=env,
                                       stdout=subprocess.DEVNULL, stderr=log)
            wait_socket(process, path)
            return process
        service = start()
        producer = root / "producer.py"
        producer.write_text("import os,sys\nfrom pathlib import Path\ndata=Path(sys.argv[1]).read_bytes()\n"
                            "for i in range(0,len(data),137):\n os.write(2,data[i:i+137])\n"
                            "print('{\"completed\":true}',flush=True)\nsys.exit(int(sys.argv[2]))\n")
        def invoke(raw, code=0):
            source = root / (str(uuid.uuid4()) + ".bin")
            source.write_bytes(raw)
            return subprocess.run([str(binaries / "mrc-observe"), "--error-socket", str(path), "--",
                                   sys.executable, str(producer), str(source), str(code)],
                                  env=env, capture_output=True, timeout=30)
        def retained(report, raw):
            value = rpc(path, "get", {"report_id": report["report_id"]})
            assert value["header"] == report
            assert read_all(path, "read_raw", {"observation_id": value["observation_id"]}) == raw
            return value
        try:
            trace = str(uuid.uuid4())
            warning = header(trace, level="warning", code="material_warning")
            raw = encode(warning)
            result = invoke(raw)
            assert result.returncode == 0 and json.loads(result.stdout)["completed"] is True
            retained(warning, raw)
            print("PASS R03/R09/R10: warning and native facts survive successful exchange")

            report = header(trace, request_id="opaque-external")
            data = bytes(range(256)) * 5001 + b"\x1b[2J<script>must remain data</script>"
            raw = attachment(report, data)
            assert invoke(raw).returncode == 0
            metadata = retained(report, raw)
            assert metadata["attachments"][0]["report_complete"] is True
            assert read_all(path, "read_evidence", {"report_id": report["report_id"], "attachment": "body"}) == data
            print("PASS B01/B02/B10/S05: large binary source retrieved incrementally without interpretation")

            partial = header(trace)
            partial_raw = attachment(partial, b"acknowledged prefix\xff", end=False)
            assert invoke(partial_raw, 1).returncode == 1
            value = retained(partial, partial_raw)
            assert value["attachments"][0]["report_complete"] is False
            assert read_all(path, "read_evidence", {"report_id": partial["report_id"], "attachment": "body"}) == b"acknowledged prefix\xff"
            print("PASS B04/B08: absent end never establishes complete evidence")

            preadmission = header()
            rejected = encode(preadmission) + b"{\"version\":1,\"protocol\":\"mrc-message\"}\n" + b"x" * 100000 + b"\nunfinished"
            assert invoke(rejected).returncode == 0
            value = retained(preadmission, rejected)
            observation = rpc(path, "get_observation", {"observation_id": value["observation_id"]})
            assert len(observation["defects"]) >= 3
            print("PASS R08/R12/B05/C04: malformed raw bytes and preadmission identity remain retrievable")

            reports = [header(trace, request_id=str(uuid.uuid4())) for _ in range(200)]
            raw = b"".join(map(encode, reports))
            assert invoke(raw).returncode == 0
            first = retained(reports[0], raw)
            for item in reports:
                assert rpc(path, "get", {"report_id": item["report_id"]})["observation_id"] == first["observation_id"]
            print("PASS R05/B09: full report set remains accessible beyond bounded completion summary")

            before = rpc(path, "list", {})["next_after"]
            assert invoke(b"").returncode == 0
            assert rpc(path, "list", {})["next_after"] == before
            print("PASS O02: silent successful invocation creates no report")

            stop(service)
            service = start()
            retained(report, raw=attachment(report, data))
            print("PASS O07: committed bytes survive service restart")
            export = root / "export"
            result = subprocess.run([str(binaries / "mrc-error"), "export", "--socket", str(path),
                                     "--trace", trace, "--directory", str(export)], env=env,
                                    capture_output=True, timeout=30)
            assert result.returncode == 0, result.stderr
            for line in (export / "MANIFEST.sha256").read_text().splitlines():
                digest, name = line.split("  ", 1)
                assert hashlib.sha256((export / name).read_bytes()).hexdigest() == digest
            assert (export / (report["report_id"] + "-attachment-0.bin")).read_bytes() == data
            print("PASS B10: public export checksums match exact retained bytes")
        finally:
            stop(service)
            log.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
