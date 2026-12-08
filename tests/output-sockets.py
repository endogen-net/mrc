#!/usr/bin/env python3
"""Target-machine acceptance for actual native provider and component socket output."""
import argparse, http.server, importlib.util, json, pathlib, socket, subprocess, tempfile, threading, uuid

spec=importlib.util.spec_from_file_location('outcomes',pathlib.Path(__file__).with_name('output-outcomes.py'))
fixtures=importlib.util.module_from_spec(spec);spec.loader.exec_module(fixtures)

class Receiver:
    def __init__(self,path):
        self.path=str(path);self.frames=[];self.errors=[];self.stop=threading.Event();self.children=[]
        self.socket=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM);self.socket.bind(self.path);self.socket.listen(32);self.socket.settimeout(.05)
        self.thread=threading.Thread(target=self.accept);self.thread.start()
    def accept(self):
        while not self.stop.is_set():
            try: connection,_=self.socket.accept()
            except socket.timeout: continue
            except OSError: break
            child=threading.Thread(target=self.read,args=(connection,));self.children.append(child);child.start()
    def read(self,connection):
        try:
            connection.settimeout(5)
            with connection,connection.makefile('rb') as stream:
                for line in stream:
                    assert line.endswith(b'\n') and len(line)<=34*1024*1024
                    frame=json.loads(line);assert frame['protocol']=='mrc-output' and frame['version']==2
                    assert frame['target_id']=='selected' and frame['surface'] and frame['values']
                    assert 'payload' not in frame;self.frames.append(frame)
        except Exception as error:self.errors.append(repr(error))
    def close(self):
        self.stop.set();self.thread.join();self.socket.close()
        for thread in self.children:thread.join()
        assert not self.errors,self.errors
        return self.frames

def main():
    parser=argparse.ArgumentParser();parser.add_argument('--bin-dir',type=pathlib.Path,required=True);args=parser.parse_args();bins=args.bin_dir.resolve()
    try:
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM):pass
    except OSError as error:raise SystemExit(f'BLOCKED: Unix sockets unavailable: {error}')
    server=http.server.ThreadingHTTPServer(('127.0.0.1',0),fixtures.Provider);thread=threading.Thread(target=server.serve_forever);thread.start()
    base=f'http://127.0.0.1:{server.server_port}'
    credentials={'access_token':'synthetic-token','expires_at':4102444800}
    settings={'model':'fixture','reasoning_effort':'low','reasoning_summary':'none','reasoning_context':'current_turn','instructions':''}
    def turn(path):return {'protocol':'mrc-component','version':1,'trace_id':str(uuid.uuid4()),'operation':'turn','input':{'context':[{'type':'message','message':{'role':'user','content':'hello'}}]},'config':{'credentials':credentials,'settings':settings,'response_url':base+path}}
    checks=0
    try:
        with tempfile.TemporaryDirectory(prefix='mrc-output-') as temporary:
            root=pathlib.Path(temporary)
            def invoke(binary,request,select):
                nonlocal checks
                receiver=Receiver(root/f'{checks}.sock')
                request['output_targets']=[{'id':'selected','socket_path':receiver.path,'select':select}]
                try:
                    out=subprocess.run([str(bins/binary),'invoke'],input=(json.dumps(request)+'\n').encode(),capture_output=True,timeout=20)
                    assert out.returncode==0 and not out.stderr,(out.returncode,out.stderr)
                finally:frames=receiver.close()
                assert all(f['trace_id']==request['trace_id'] for f in frames)
                checks+=1;return frames,json.loads(out.stdout)
            frames,_=invoke('mrc-turn',turn('/complete'),{'kinds':['data'],'surfaces':['provider.response'],'fields':['/usage/future','/usage/future/0','/future_response','/absent']})
            assert len(frames)==1 and frames[0]['values']=={'/usage/future':[None,False,{'x':4}],'/usage/future/0':None,'/future_response':{'values':[1,2]}},frames
            frames,_=invoke('mrc-turn',turn('/complete'),{'kinds':['data'],'surfaces':['provider.event'],'fields':['/response/future_response']})
            assert len(frames)==1 and frames[0]['values']['/response/future_response']=={'values':[1,2]},frames
            frames,_=invoke('mrc-turn',turn('/complete'),{'kinds':['data'],'surfaces':['provider.http'],'fields':['/status','/headers/x-future']})
            assert len(frames)==1 and frames[0]['values']=={'/status':200,'/headers/x-future':['opaque-value']},frames
            frames,product=invoke('mrc-turn',turn('/quota'),{'kinds':['data'],'surfaces':['provider.error'],'fields':['/body/error/future']})
            assert not product['result']['result_complete'] and len(frames)==1 and frames[0]['values']['/body/error/future']==[None,{'remaining':0}],frames
            frames,_=invoke('mrc-turn',turn('/complete'),{'kinds':['data'],'surfaces':['future.unknown'],'fields':['/absent']});assert not frames,frames
            wrapper=root/'turn.py';wrapper.write_text("import json,subprocess,sys\nr=json.loads(sys.stdin.buffer.readline());r['config']['response_url']=sys.argv[2]\np=subprocess.run([sys.argv[1],'invoke'],input=(json.dumps(r)+'\\n').encode())\nsys.exit(p.returncode)\n")
            request={'protocol':'mrc-component','version':1,'trace_id':str(uuid.uuid4()),'operation':'run','input':{'history':[],'items':[{'type':'message','message':{'role':'user','content':'hello'}}]},'config':{'credentials':dict(type='snapshot',**credentials),'settings':settings,'turn_endpoint':{'command':'/usr/bin/python3','args':[str(wrapper),str(bins/'mrc-turn'),base+'/complete']},'execute_endpoint':{'command':str(bins/'mrc-execute'),'args':['invoke']}}}
            frames,product=invoke('mrc-run',request,{'kinds':['data'],'components':['mrc-run'],'surfaces':['progress']})
            assert product['result']['result_complete'] and frames,frames
            assert any(f['values']['']['event_data'].get('turns')==1 for f in frames),frames
            assert all(f['component']=='mrc-run' and f['surface']=='progress' for f in frames)
        print(f'PASS: {checks} real Unix-socket executable cases; native values, silence, correlation, provider errors, Run progress.')
    finally:server.shutdown();server.server_close();thread.join()
if __name__=='__main__':main()
