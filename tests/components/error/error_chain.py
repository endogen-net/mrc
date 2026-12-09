#!/usr/bin/env python3
"""Real process/AF_UNIX acceptance; never substitutes an in-memory transport.
Usage: error_chain.py /absolute/mrc-error /absolute/mrc-observe /absolute/failed_attempts
All state belongs to an automatically removed temporary directory.
"""
import base64,json,pathlib,socket,subprocess,sys,tempfile,time,uuid

def rpc(path,operation,value):
    request_id=str(uuid.uuid4())
    request=dict(protocol="mrc-error-store",version=1,request_id=request_id,operation=operation,input=value)
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as connection:
        connection.settimeout(10);connection.connect(str(path));connection.sendall(json.dumps(request).encode()+b"\n")
        with connection.makefile("rb") as reader:
            line=reader.readline(2*1024*1024+1)
    assert len(line)<=2*1024*1024 and line.endswith(b"\n")
    reply=json.loads(line);assert reply["request_id"]==request_id and reply["status"]=="ok",reply
    return reply["result"]

def main():
    error,observe,fixture=map(lambda s:str(pathlib.Path(s).resolve()),sys.argv[1:])
    # Fail visibly when the environment cannot exercise the promised boundary.
    probe=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM);probe.close()
    with tempfile.TemporaryDirectory(prefix="mrc-error-") as directory:
        root=pathlib.Path(directory);path=root/"error.sock";trace=str(uuid.uuid4())
        with (root/"service.stderr").open("wb") as service_stderr:
            service=subprocess.Popen([error,"serve","--socket",str(path),"--directory",str(root/"store")],stdout=subprocess.PIPE,stderr=service_stderr)
            try:
                until=time.monotonic()+10
                while not path.exists():
                    assert service.poll() is None,"Error service exited during startup"
                    assert time.monotonic()<until,"Error service did not start"
                    time.sleep(.01)
                result=subprocess.run([observe,"--error-socket",str(path),"--",fixture,trace],capture_output=True,timeout=20)
                assert result.returncode==0,(result.returncode,result.stderr)
                assert json.loads(result.stdout)["result"]["completed"] is True
                page=rpc(path,"list",dict(trace_id=trace));assert len(page["reports"])==2,page
                expected=bytes(n%256 for n in range(150000))
                for report in page["reports"]:
                    report_id=report["report_id"];metadata=rpc(path,"get",dict(report_id=report_id))
                    assert metadata["header"]["disposition"]=="observation"
                    assert metadata["attachments"][0]["report_complete"] is True
                    received=bytearray()
                    while len(received)<len(expected):
                        chunk=rpc(path,"read_evidence",dict(report_id=report_id,attachment="body",offset=len(received),length=7001))
                        data=base64.b64decode(chunk["data_base64"],validate=True);assert data;received.extend(data)
                    assert received==expected
                before=rpc(path,"list",{})["next_after"]
                silent=subprocess.run([observe,"--error-socket",str(path),"--","/bin/true"],capture_output=True,timeout=10)
                assert silent.returncode==0 and rpc(path,"list",{})["next_after"]==before
                unavailable=subprocess.run([observe,"--error-socket",str(root/"absent.sock"),"--",fixture,str(uuid.uuid4())],capture_output=True,timeout=15)
                assert unavailable.returncode==0
                reports=[json.loads(line) for line in unavailable.stderr.splitlines()]
                assert sum(r.get("code")=="retention_unconfirmed" for r in reports)==1,reports
            finally:
                service.terminate()
                try:service.wait(timeout=10)
                except subprocess.TimeoutExpired:service.kill();service.wait()
    print("PASS: failed attempts survive successful exchange; exact binary retrieval; silent success omitted; unavailable archive leaves result unchanged")
if __name__=="__main__":main()
