//! Public Run -> Execute -> tool -> Gate -> Artifact retrieval past the default window.
use std::{fs, process::Command};

mod support;

const PROVIDER: &str = r#"
import base64,json,pathlib,sys
r=json.load(sys.stdin); directory=pathlib.Path(sys.argv[1]); enabled=sys.argv[2]!='off'; many=sys.argv[2] in ['many','fail']; failed=sys.argv[2]=='fail'
def failure(kind,value,tb):
 import traceback
 (directory/'provider-error').write_text(''.join(traceback.format_exception(kind,value,tb)))
 sys.__excepthook__(kind,value,tb)
sys.excepthook=failure
context=r['input']['context']; results=[e for e in context if e['type']=='tool_result']
assert ('artifact_retrieve' in [t['name'] for t in r['input']['tools']])==enabled
assert ('artifact_retrieve_many' in [t['name'] for t in r['input']['tools']])==enabled
originals_path=directory/'originals.json'
originals=json.loads(originals_path.read_text()) if originals_path.exists() else {}
for i,e in enumerate(results):
 ref=e['output']['reference']
 assert 'note' not in e['output'] and set(ref) <= {'retrieve_response','retrieve_stdout','retrieve_stderr'},ref
 if i==0:
  assert ref['retrieve_stdout']['relative_path'].endswith('/output/stdout.bin'),ref
  import subprocess
  req=dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id='read-stream',operation='artifact_retrieve',input=ref['retrieve_stdout'],config={})
  got=subprocess.run([sys.argv[3],'invoke'],input=json.dumps(req)+'\n',text=True,capture_output=True,timeout=10)
  assert got.returncode==0,got.stderr
  assert base64.b64decode(json.loads(got.stdout)['result']['data'])==b'result 0 \xe7\x95\x8c\n'
 if not e['output'].get('output_omitted') and i<34:
  assert 'retained' not in e['output']['output']['stdout']
 assert e['id']==('result-'+str(i) if i<34 else 'retrieve-old')
 if not e['output'].get('output_omitted'):
  if e['id'] in originals: assert originals[e['id']]==e
  else: originals[e['id']]=e
originals_path.write_text(json.dumps(originals))
# All fresh results are seen once. Older results, not arbitrary text, are projected.
omitted=0 if len(results)<=32 else len(results)-1
for i,e in enumerate(results):
 if i<omitted:
  assert e['output']['output_omitted'] is True
  assert e['output']['reference']['retrieve_response']==originals[e['id']]['output']['reference']['retrieve_response']
 else:
  assert e==originals[e['id']]
assert [e['message']['content'] for e in context if e['type']=='message' and e['message']['role']=='user']==['Keep messages and original evidence.']
with (directory/'requests.jsonl').open('a') as f: f.write(json.dumps(r)+'\n')
calls=[]; text=''
if len(results)<34:
 # Reach the real default boundary in a bounded number of model turns.
 end=32 if not results else len(results)+1
 for i in range(len(results),end):
  calls.append(dict(id='result-'+str(i),name='exec',arguments=dict(command="printf 'result %s 界\\n' "+str(i),cwd=str(directory),max_output_bytes=4 if i==0 else 1024,timeout_seconds=5)))
elif enabled and len(results)==34:
 if many:
  calls=[dict(id='retrieve-old',name='artifact_retrieve_many',arguments=dict(items=[results[i]['output']['reference']['retrieve_response'] for i in [1,0]]))]
 else:
  calls=[dict(id='retrieve-old',name='artifact_retrieve',arguments=results[0]['output']['reference']['retrieve_response'])]
else:
 if enabled:
  read=results[-1]['output']['output']
  if failed:
   assert read==dict(result_complete=False),read
   assert read.get('complete') is not True and read.get('items')!=[],read
   reads=[]; order=[]
  elif many:
   assert read.get('complete') and read.get('requested_items')==2 and len(read.get('items',[]))==2,read
   reads=read['items']; order=[1,0]
  else:
   reads=[read]; order=[0]
  for position,(item,i) in enumerate(zip(reads,order)):
   assert item.get('encoding')=='utf8' and item.get('eof') and item['read_error'] is None,item
   raw=item['data'].encode()
   if many:
    reference=originals['result-'+str(i)]['output']['reference']['retrieve_response']
    assert item['position']==position and item['artifact_id']==reference['artifact_id'] and item['offset']==reference['offset']
    assert item['bytes_read']==len(raw)
   original=json.loads(raw)
   assert original['trace_id']==r['trace_id']
   assert str(__import__('uuid').UUID(original['request_id']))==original['request_id']
   for stream in ('stdout','stderr'): original['result'][stream].pop('retained',None)
   assert original['result']==originals['result-'+str(i)]['output']['output']
   assert original['result']['stdout']['excerpt']['truncated']==(i==0)
 text='Verified original retrieval' if enabled else 'Verified full-result preservation'
output=[dict(type='function_call',id='wire-'+c['id'],call_id=c['id'],namespace='mrc',name=c['name'],arguments=json.dumps(c['arguments']),status='completed') for c in calls]
if not calls: output=[dict(type='message',id='answer',status='completed',role='assistant',content=[dict(type='output_text',text=text,annotations=[])])]
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation=dict(version=1,provider='openai_responses',output=output))))))
"#;

const CHECK: &str = r#"
import json,pathlib,subprocess,sys,time
run,execute,tool,artifact,gate,adapter,directory,mode=sys.argv[1:]
directory=pathlib.Path(directory); enabled=mode!='off'; process=None
config=dict(include_evidence=True,credentials=dict(type='snapshot',access_token='fixture-only',expires_at=9999999999),settings=dict(model='fixture',instructions='',reasoning_effort='none',reasoning_summary='none',reasoning_context='current_turn'),turn_endpoint=dict(command='python3',args=[str(directory/'provider.py'),str(directory),mode,artifact]),execute_endpoint=dict(command=execute,args=['invoke']),tool_binaries=[tool],artifact=dict(binary=artifact,store_root=str(directory/'store')),max_turns=5)
# Force a one-byte budget. The whole first batch is fresh and must appear once.
config['tool_result_bytes']=1
if enabled:
 socket=directory/'gate.sock'; path=directory/'gate.json'
 # Deliberately reject the failure case without changing the production budget.
 path.write_text(json.dumps(dict(socket_path=str(socket),targets=dict(artifact=dict(command=artifact,args=['invoke'],cwd=None)),max_connections=8,max_timeout_seconds=120 if mode=='fail' else None,exports=[])))
 process=subprocess.Popen([gate,'serve','--config',str(path)],stdout=subprocess.DEVNULL,stderr=subprocess.PIPE)
 config['tool_binaries'].append(adapter);config['runtime']=dict(gate_sockets=dict(artifact=str(socket)))
try:
 if process:
  for _ in range(100):
   if socket.exists(): break
   assert process.poll() is None,'Gate exited before listening'
   time.sleep(.02)
  else: raise AssertionError('Gate did not listen')
 r=dict(protocol='mrc-component',version=1,trace_id='12345678-1234-4234-8234-123456789abc',request_id='window-test',operation='run',input=dict(history=[],items=[dict(type='message',message=dict(role='user',content='Keep messages and original evidence.'))]),config=config)
 p=subprocess.run([run,'invoke'],input=json.dumps(r)+'\n',text=True,capture_output=True,timeout=120)
 assert p.returncode==0,((directory/'provider-error').read_text() if (directory/'provider-error').exists() else p.stderr[-8000:])
 result=json.loads(p.stdout)['result']; assert result['result_complete'] is True
 assert result['tool_calls_completed']==(35 if enabled else 34)
 requests=[json.loads(line) for line in (directory/'requests.jsonl').read_text().splitlines()]
 assert len(requests)==(5 if enabled else 4)
 originals=json.loads((directory/'originals.json').read_text())
 retained=[e for e in result['evidence']['history'] if e['type']=='tool_result']
 assert len(retained)==len(originals)
 for e in retained:
  assert not e['output'].get('output_omitted')
  projected=originals[e['id']]['output']
  assert projected['reference']['retrieve_response']==e['output']['reference']['retrieve_response']
  if e['id']!='retrieve-old':
   assert e['output']['output']['stdout']['retained']['path']
   assert 'index_hints' in e['output']['reference']
   assert e['output']['output']['stdout']['excerpt']==projected['output']['stdout']['excerpt']
  assert e['output']['reference'] is not None
 # Recording remains enabled even in the no-retrieval-tool case.
 assert len(result['evidence']['artifacts'])==len(retained)
 print('PASS '+mode+': byte-budget projection, original history and '+('model retrieval through Gate' if enabled else 'no-tool preservation'))
finally:
 if process:
  process.terminate(); process.communicate(timeout=10)
"#;

fn check(mode: &str) {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("provider.py"), PROVIDER).unwrap();
    let output = Command::new("python3")
        .args(["-c", CHECK, env!("CARGO_BIN_EXE_mrc-run")])
        .arg(support::binary("execute/target/debug/mrc-execute"))
        .arg(support::binary("tools/exec/target/debug/mrc-tool-exec"))
        .arg(support::binary("artifact/target/debug/mrc-artifact"))
        .arg(support::binary("runtime-gate/target/debug/mrc-runtime-gate"))
        .arg(support::binary("tools/artifact/target/debug/mrc-tool-artifact"))
        .arg(directory.path())
        .arg(mode)
        .output()
        .unwrap();
    assert!(output.status.success(), "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}

#[test]
fn older_references_are_model_retrievable_through_gate() {
    check("on");
}

#[test]
fn recorded_results_project_references_even_without_retrieval_tool() {
    check("off");
}

#[test]
fn two_projected_references_form_one_batch_result_through_gate() {
    check("many");
}

#[test]
fn failed_gate_batch_is_not_successful_empty_items() {
    check("fail");
}
