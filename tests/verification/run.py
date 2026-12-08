#!/usr/bin/env python3
"""Reproduce source-only verification with private temporary fixtures.
Usage: python3 tests/verification/run.py --target /absolute/test-target --logs /absolute/test-logs [--offline]
No installation, credentials, live services or real SSH are selected.
Nonzero test commands are recorded faithfully and make this runner fail.
"""
import argparse, hashlib, json, os, signal, subprocess, time
from pathlib import Path
PACKAGES='wire scratch reporting invocation error output output-registration terminal-ui presentation presentation-config auth state goal policy understanding artifact turn tools/exec tools/files tools/git tools/code tools/artifact tools/understanding execute runtime-gate tools/host tools/broker tools/goal tools/setup queue tools/queue context run host broker setup submit consolidate cli flow'.split()
OPTIN='tools/files tools/git tools/code tools/understanding understanding context consolidate flow'.split()

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target',type=Path,required=True)
    parser.add_argument('--logs',type=Path,required=True)
    parser.add_argument('--offline',action='store_true')
    args=parser.parse_args();root=Path(__file__).resolve().parents[2]
    assert args.target.is_absolute() and args.logs.is_absolute()
    args.logs.mkdir(parents=True,exist_ok=True);os.umask(0o077)
    env=os.environ.copy();env.pop('MRC_ERROR_SOCKET',None);env.pop('NO_COLOR',None)
    env.update(CARGO_TARGET_DIR=str(args.target),CARGO_BUILD_JOBS='2',CARGO_PROFILE_DEV_DEBUG='0',CARGO_PROFILE_TEST_DEBUG='0',CARGO_INCREMENTAL='0')
    bins=args.target/'debug';env['PATH']=str(bins)+os.pathsep+env['PATH']
    if args.offline:env['CARGO_NET_OFFLINE']='true'
    mapping={'MRC_TEST_QUEUE_BIN':'queue','MRC_GIT_TEST_EXECUTE':'execute','MRC_FILES_TEST_EXECUTE':'execute','MRC_CODE_TEST_EXECUTE':'execute','MRC_FLOW_TEST_RUN':'run','MRC_STATE_TEST_EXECUTABLE':'state','MRC_POLICY_TEST_EXECUTABLE':'policy','MRC_UNDERSTANDING_BINARY':'understanding','MRC_RUNTIME_GATE_BINARY':'runtime-gate','MRC_RUNTIME_INVOKE_BINARY':'runtime-invoke','MRC_RUN_TEST_EXECUTE':'execute','MRC_EXECUTE_BINARY':'execute','MRC_STATE_BINARY':'state'}
    mapping.update({'MRC_CONTEXT_TEST_'+x.upper():x for x in ['state','policy','understanding','context','run','execute']})
    env.update({k:str(bins/('mrc-'+v)) for k,v in mapping.items()})
    results=[]
    def run(name,cmd):
        log=args.logs/(name+'.log');start=time.monotonic()
        with log.open('w') as output:
            child=subprocess.Popen(cmd,cwd=root,env=env,stdout=output,stderr=subprocess.STDOUT,start_new_session=True)
            try:code=child.wait(timeout=1800)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid,signal.SIGKILL);child.wait();code=124
        results.append(dict(check=name,command=cmd,exit=code,log=log.name,seconds=round(time.monotonic()-start,2)))
        (args.logs/'results.json').write_text(json.dumps(results,indent=2));print(name,code,flush=True)
        return code
    if run('build',['make','PROFILE=debug','ALL=1']):return 1
    for name in PACKAGES:
        command=['cargo','test','--locked','--manifest-path','components/'+name+'/Cargo.toml','--no-fail-fast']
        if name=='reporting':command+=['--features','sqlite']
        if name=='invocation':command+=['--features','forward']
        run('suite-'+name.replace('/','-'),command)
    for name in OPTIN:
        run('optin-'+name.replace('/','-'),['cargo','test','--locked','--manifest-path','components/'+name+'/Cargo.toml','--no-fail-fast','--','--ignored'])
    run('queue-retention',['cargo','test','--locked','--manifest-path','components/error/Cargo.toml','--test','queue_evidence','--','--ignored'])
    run('fixture-build',['cargo','build','--locked','--manifest-path','components/reporting/Cargo.toml','--example','failed_attempts'])
    run('scratch',['python3','tests/scratch.py',str(bins)])
    run('entrypoints',['python3','tests/verification/entrypoints.py',str(bins)])
    run('error-chain',['python3','components/error/tests/error_chain.py',str(bins/'mrc-error'),str(bins/'mrc-observe'),str(bins/'examples/failed_attempts')])
    for name in ['runtime_chain','retention_acceptance']:run(name,['python3','components/error/tests/'+name+'.py',str(bins)])
    return int(any(r['exit'] for r in results))
if __name__=='__main__':raise SystemExit(main())
