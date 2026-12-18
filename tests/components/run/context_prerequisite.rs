//! Executable acceptance for bounded context, retained bytes and model retrieval.
use std::{fs, process::Command};

const RUN: &str = env!("CARGO_BIN_EXE_mrc-run");
const PROVIDER: &str = r#"
import base64,json,os,sys
envelope=json.load(sys.stdin)
request=envelope['input']
request['history']=request.pop('context')
with open(sys.argv[1], 'a') as log: log.write(json.dumps(request)+'\n')
results=[e for e in request['history'] if e['type']=='tool_result']
recording=any(t['name']=='artifact_retrieve' for t in request['tools'])
assert sorted(t['name'] for t in request['tools'])==(['artifact_retrieve','artifact_retrieve_many','exec','set_reasoning_effort'] if recording else ['exec','set_reasoning_effort'])
expected=bytes(range(256))*8192
for i,e in enumerate(results[:2]):
 assert e['id']=='large-'+str(i)
 stream=e['output']['output']['stdout']
 assert stream['excerpt']['encoding']=='base64'
 assert base64.b64decode(stream['excerpt']['data'],validate=True)==expected[:65536]
 assert stream['excerpt']['truncated'] is True
 assert stream['bytes_observed']==len(expected) and stream['eof'] is True
 assert stream['read_error'] is None
for e in request['history']:
 if e['type']=='continuation' and e['continuation']['output'][0]['type']=='reasoning':
  assert e['continuation']['output'][0]==dict(type='reasoning',id='reason-1',encrypted_content='opaque',summary=[dict(type='summary_text',text='unchanged')])
if len(results)<2:
 developer=[e for e in request['history'] if e['type']=='message' and e['message']['role']=='developer']
 cwd=json.loads(developer[-1]['message']['content'])['turn_workspace']['location']['files'] if developer else os.path.dirname(sys.argv[1])
 call=dict(id='large-'+str(len(results)),name='exec',arguments=dict(command="python3 -c 'import sys; sys.stdout.buffer.write(bytes(range(256))*8192)'",cwd=cwd,timeout_seconds=10,max_output_bytes=65536))
 output=[dict(type='reasoning',id='reason-1',encrypted_content='opaque',summary=[dict(type='summary_text',text='unchanged')]),dict(type='function_call',id='wire-'+call['id'],call_id=call['id'],namespace='mrc',name='exec',arguments=json.dumps(call['arguments']),status='completed')]
 text='';calls=[call]
elif recording and len(results)==2:
 call=dict(id='retrieve-first',name='artifact_retrieve',arguments=results[0]['output']['reference']['retrieve_response'])
 output=[dict(type='function_call',id='wire-read',call_id=call['id'],namespace='mrc',name=call['name'],arguments=json.dumps(call['arguments']),status='completed')]
 text='';calls=[call]
else:
 if recording:
  read=results[-1]['output']['output']
  assert read['encoding']=='utf8' and read['data'].startswith('{')
  assert read['bytes_read']==4096 and read['truncated'] is True
 text='done';calls=[]
 output=[dict(type='message',id='msg',status='completed',role='assistant',content=[dict(type='output_text',text=text,annotations=[])])]
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=envelope['trace_id'],request_id=envelope['request_id'],result=dict(result_complete=True,turn=dict(text=text,calls=calls,continuation=dict(version=1,provider='openai_responses',output=output))))))
"#;

const CHECK: &str = r#"
import atexit,base64,json,pathlib,subprocess,sys,time
run,execute,tool,artifact,provider,directory,mode,gate,adapter=sys.argv[1:]
directory=pathlib.Path(directory); recording=mode=='on'
def invoke(binary,request):
 p=subprocess.run([binary]+["invoke"],input=(json.dumps(request)+'\n').encode(),stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=30)
 return p.returncode,(json.loads(p.stdout) if p.stdout else {'records':[json.loads(l) for l in p.stderr.splitlines()]})
request=dict(version=1,include_evidence=True,credentials=dict(type='snapshot',access_token='fixture-secret',expires_at=9999999999),history=[dict(type='message',message=dict(role='user',content='large output'))],settings=dict(model='fixture',instructions='',reasoning_effort='none',reasoning_summary='none',reasoning_context='current_turn'),turn_endpoint=dict(command='python3',args=[provider,str(directory/'requests')]),execute_endpoint=dict(command=execute,args=['invoke']),tool_binaries=[tool],max_turns=4)
if recording:
 directory.chmod(0o700)
 config=directory/'gate.json'; sock=directory/'gate.sock'
 config.write_text(json.dumps(dict(socket_path=str(sock),targets=dict(artifact=dict(command=artifact,args=['invoke'],cwd=None)),max_connections=8,max_timeout_seconds=None,exports=[])))
 process=subprocess.Popen([gate,'serve','--config',str(config)],stdout=subprocess.DEVNULL,stderr=subprocess.PIPE)
 def cleanup():
  process.terminate(); process.communicate(timeout=10)
 atexit.register(cleanup)
 for _ in range(100):
  if sock.exists(): break
  assert process.poll() is None,process.stderr.read().decode()
  time.sleep(.02)
 else: raise AssertionError('test Gate did not listen')
 request['artifact']=dict(binary=artifact,store_root=str(directory/'store'),preview={})
 request['tool_binaries'].append(adapter)
 request['runtime']=dict(gate_sockets=dict(artifact=str(sock)))
request={'trace_id':'12345678-1234-4234-8234-123456789abc','protocol':'mrc-component','version':1,'operation':'run','input':{'history':[],'items':request.pop('history')},'config':{k:v for k,v in request.items() if k!='version'}}
code,outcome=invoke(run,request)
assert code==0 and outcome['result']['result_complete'] is True, outcome
assert outcome['result']['tool_calls_completed']==(3 if recording else 2) and outcome['result']['turns']==(4 if recording else 3)
assert 'settlement' not in outcome
requests=[json.loads(line) for line in (directory/'requests').read_text().splitlines()]
assert len(requests)==(4 if recording else 3)
results=[e for e in outcome['result']['evidence']['history'] if e['type']=='tool_result']
assert len(results)==(3 if recording else 2)
expected=bytes(range(256))*8192
for i,e in enumerate(results[:2]):
 # A projected delivery stays unchanged until compaction. Evidence retains the full exchange.
 projected=[x for x in requests[i+1]['history'] if x['type']=='tool_result' and x['id']==e['id']]
 assert len(projected)==1
 for r in requests[i+2:]:
  assert [x for x in r['history'] if x['type']=='tool_result' and x['id']==e['id']]==projected
 reference=e['output']['reference']
 if recording:
  view=projected[0]['output']
  assert view['reference']['retrieve_response']==reference['retrieve_response']
  assert view['output']['stdout']['excerpt']==e['output']['output']['stdout']['excerpt']
  assert 'retained' not in view['output']['stdout']
 else:
  assert projected==[e]
 if not recording:
  assert len(e['output']['output']['stdout']['excerpt']['data'])==87384
  assert reference is None and e['output']['output']['stdout']['retained'] is None
  continue
 assert e['output']['output']['stdout']['bytes_observed']==len(expected)
 record=next(a for a in outcome['result']['evidence']['artifacts'] if a['location']['workspace']['artifact_id']==reference['artifact_id'])
 assert record['calls'][0]['id']==e['id'] and record['calls'][0]['delivery']['reference']['exchange']==reference['exchange']
 workspace=record['location']['workspace']; base=pathlib.Path(record['location']['directory'])
 def retrieve(path):
  relative=str(pathlib.Path(path).relative_to(base)) if pathlib.Path(path).is_absolute() else path; offset=0; chunks=[]
  while True:
   c,response=invoke(artifact,dict(trace_id='12345678-1234-4234-8234-123456789abc',protocol='mrc-component',version=1,operation='retrieve',input=dict(artifact_id=workspace['artifact_id'],relative_path=relative,offset=offset,max_bytes=65536),config=dict(store_root=workspace['store_root'])))
   assert c==0 and response['version']==1 and 'status' not in response,response
   read=response['result']; data=base64.b64decode(read['data'],validate=True)
   assert read['encoding']=='base64' and read['offset']==offset
   assert len(data)==read['bytes_read'] and len(data)<=65536 and read['read_error'] is None
   chunks.append(data); offset+=len(data)
   if read['eof'] is True:
    assert read['truncated'] is False
    return b''.join(chunks)
   assert data and read['eof'] is False and read['truncated'] is True
 # Retrieve canonical full request/response through the actual Artifact binary,
 # not sibling internals or direct file reads, using the acknowledged references.
 response=json.loads(retrieve(reference['exchange']['stdout']))
 source=json.loads(retrieve(reference['exchange']['request']))
 assert response['version']==1 and response['request_id']==source['request_id'] and 'status' not in response
 assert response['trace_id']==source['trace_id']=='12345678-1234-4234-8234-123456789abc'
 assert str(__import__('uuid').UUID(source['request_id']))==source['request_id']
 full=response['result']; retained=full['stdout']['retained']
 assert retained['encoding']=='raw' and retained['complete'] is True
 assert retained['bytes_written']==len(expected) and retained['write_error'] is None
 assert retrieve(reference['exchange']['directory']+'/output/stdout.bin')==expected
 assert len(full['stdout']['excerpt']['data'])==87384
 assert full==e['output']['output']
 assert source['operation']=='exec'
 continuation=next(x['continuation'] for x in outcome['result']['evidence']['history'] if x['type']=='continuation' and any(y.get('call_id')==e['id'] for y in x['continuation']['output']))
 assert source['input']==json.loads(continuation['output'][1]['arguments'])
 c,response=invoke(artifact,dict(trace_id='12345678-1234-4234-8234-123456789abc',protocol='mrc-component',version=1,operation='retrieve',input=dict(artifact_id=workspace['artifact_id'],relative_path='missing-evidence',offset=0,max_bytes=1024),config=dict(store_root=workspace['store_root'])))
 assert c==1 and response['records'][0]['level']=='error' and 'result' not in response
 # Raw storage operations are not Execute operations; model access uses tool calls.
 c,response=invoke(execute,dict(trace_id='12345678-1234-4234-8234-123456789abc',protocol='mrc-component',version=1,operation='retrieve',input={},config=dict(workspace=workspace,relative_path='missing-evidence',offset=0,max_bytes=1024)))
 assert c==2 and response['records'][0]['code']=='input_invalid'
if not recording:
 assert outcome['result']['evidence']['artifacts']==[] and not (directory/'store').exists()
 assert not list(directory.rglob('*.bin'))
 assert not list(directory.rglob('protocol.stdout'))
 assert all(not [x for x in r['history'] if x['type']=='message' and x['message']['role']=='developer'] for r in requests)
else:
 assert results[0]['output']['reference']['artifact_id']!=results[1]['output']['reference']['artifact_id']
print('verified '+mode+': tool-owned bounds, preserved context/continuation/references; '+('model-callable retrieval' if recording else 'no hidden recording'))
"#;

mod support;

fn check(mode: &str) {
    let dir = tempfile::tempdir().unwrap();
    let provider = dir.path().join("provider.py");
    fs::write(&provider, PROVIDER).unwrap();
    let output = Command::new("python3")
        .args(["-c", CHECK, RUN])
        .arg(support::binary("execute/target/debug/mrc-execute"))
        .arg(support::binary("tools/exec/target/debug/mrc-tool-exec"))
        .arg(support::binary("artifact/target/debug/mrc-artifact"))
        .arg(provider)
        .arg(dir.path())
        .arg(mode)
        .arg(support::binary("runtime-gate/target/debug/mrc-runtime-gate"))
        .arg(support::binary("tools/artifact/target/debug/mrc-tool-artifact"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn large_stored_results_are_bounded_and_model_can_retrieve_earlier_turn() {
    check("on");
}

#[test]
fn large_artifact_omitted_results_keep_explicit_tool_bounds_without_storage() {
    check("off");
}
