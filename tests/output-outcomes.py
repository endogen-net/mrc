#!/usr/bin/env python3
"""Actual Turn/Run executables against a local synthetic HTTP provider. No live credentials."""
import argparse, copy, http.server, json, pathlib, subprocess, tempfile, threading, uuid

class Provider(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_): pass
    def do_POST(self):
        self.rfile.read(int(self.headers.get('Content-Length','0')))
        if self.path == '/quota':
            status, mime = 429, 'application/json'
            body = json.dumps({'error':{'code':'insufficient_quota','message':'Fixture quota exceeded','future':[None,{'remaining':0}]}}).encode()
        elif self.path == '/malformed':
            status, mime, body = 200, 'text/event-stream', b'data: not-json\n\n'
        else:
            status, mime = 200, 'text/event-stream'
            response={'status':'completed','output':[{'type':'message','id':'m1','role':'assistant','status':'completed','content':[{'type':'output_text','text':'answer','annotations':[]}]}], 'usage':{'input_tokens':2,'output_tokens':1,'total_tokens':3,'future':[None,False,{'x':4}]},'future_response':{'values':[1,2]}}
            body=('data: '+json.dumps({'type':'response.completed','response':response})+'\n\n').encode()
        self.send_response(status);self.send_header('Content-Type',mime);self.send_header('Content-Length',str(len(body)));self.send_header('X-Future','opaque-value');self.end_headers();self.wfile.write(body)

def main():
    parser=argparse.ArgumentParser();parser.add_argument('--bin-dir',type=pathlib.Path,required=True);args=parser.parse_args();bins=args.bin_dir.resolve()
    server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Provider);thread=threading.Thread(target=server.serve_forever);thread.start()
    base=f'http://127.0.0.1:{server.server_port}'
    settings={'model':'fixture','reasoning_effort':'low','reasoning_summary':'none','reasoning_context':'current_turn','instructions':''}
    credentials={'access_token':'synthetic-token','expires_at':4102444800}
    def invoke(binary, request):
        return subprocess.run([str(bins/binary),'invoke'],input=(json.dumps(request)+'\n').encode(),capture_output=True,timeout=20)
    def turn(path):
        return {'protocol':'mrc-component','version':1,'trace_id':str(uuid.uuid4()),'operation':'turn','input':{'context':[{'type':'message','message':{'role':'user','content':'hello'}}]},'config':{'credentials':credentials,'settings':settings,'response_url':base+path}}
    count=0
    try:
        for path in ['/quota','/complete']:
            out=invoke('mrc-turn',turn(path));assert out.returncode==0,(path,out.stderr);assert not out.stderr,out.stderr
            data=json.loads(out.stdout)['result']
            if path=='/quota': assert data['provider_error']['body']['error']['future']==[None,{'remaining':0}] and not data['result_complete']
            else: assert data['turn']['usage']['future']==[None,False,{'x':4}] and data['provider_response']['future_response']=={'values':[1,2]}
            count+=1
        request=turn('/complete');request['output_targets']=[{'id':'missing','socket_path':'/tmp/mrc-unavailable-output.sock','select':{'kinds':['data'],'components':['mrc-turn'],'surfaces':['future.unimplemented'],'fields':['/missing']}}]
        out=invoke('mrc-turn',request);assert out.returncode==0 and not out.stderr;count+=1
        out=invoke('mrc-turn',turn('/malformed'));assert out.returncode==1 and out.stderr;count+=1
        with tempfile.TemporaryDirectory(prefix='mrc-output-outcomes-') as temporary:
            wrapper=pathlib.Path(temporary)/'turn.py';wrapper.write_text("import json,subprocess,sys\nr=json.loads(sys.stdin.buffer.readline());r['config']['response_url']=sys.argv[2]\np=subprocess.run([sys.argv[1],'invoke'],input=(json.dumps(r)+'\\n').encode())\nsys.exit(p.returncode)\n")
            request={'protocol':'mrc-component','version':1,'trace_id':str(uuid.uuid4()),'operation':'run','input':{'history':[],'items':[{'type':'message','message':{'role':'user','content':'hello'}}]},'config':{'credentials':dict(type='snapshot',**credentials),'settings':settings,'turn_endpoint':{'command':'/usr/bin/python3','args':[str(wrapper),str(bins/'mrc-turn'),base+'/quota']},'execute_endpoint':{'command':str(bins/'mrc-execute'),'args':['invoke']}}}
            out=invoke('mrc-run',request);assert out.returncode==0,out.stderr;assert not out.stderr,out.stderr
            product=json.loads(out.stdout);assert not product['result']['result_complete'];assert product['result']['model_responses'][0]['product']['result']['provider_error']['body']['error']['code']=='insufficient_quota';count+=1
            request['config']['turn_endpoint']={'command':'/mrc-output-test-missing-binary','args':[]}
            out=invoke('mrc-run',request);assert out.returncode!=0 and b'endpoint_spawn_failed' in out.stderr;count+=1
        print(f'PASS: {count} executable output/outcome checks; synthetic HTTP only; no Unix-socket coverage.')
    finally:
        server.shutdown();server.server_close();thread.join()

if __name__=='__main__':main()
