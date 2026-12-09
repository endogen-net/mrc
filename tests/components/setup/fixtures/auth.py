#!/usr/bin/env python3
import json,sys
r=json.loads(sys.stdin.readline())
print(json.dumps(dict(protocol='mrc-component',version=1,trace_id=r['trace_id'],request_id=r['request_id'],result=dict(account_id=r['input']['account_id'],access_token='fixture-secret',expires_at=9999999999))))
