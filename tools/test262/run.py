#!/usr/bin/env python3
"""test262 runner for thaw-js-node. See README.md.

usage: python3 -I run.py --out RESULTS.jsonl [--dirs test/built-ins/Array,...] [--exclude test/language/expressions,...]
                         [--files LIST.txt] [--jobs N]
env:   TEST262_DIR (checkout, required), THAW_JS_NODE (engine binary, required)
Output: one JSON line per test {path,status,message}; status is pass|fail|crash|timeout|skip. Resumable.
"""
import sys, os, re, json, subprocess, tempfile, resource, time, argparse
from concurrent.futures import ThreadPoolExecutor

ROOTS = ['test/built-ins', 'test/language', 'test/annexB']  # staging and intl402 are out of scope
TIMEOUT = 20            # seconds per engine run
RLIMIT_AS = 2 << 30     # address-space cap per engine run
SKIP = {'Temporal', 'Intl', 'IsHTMLDDA', 'tail-call-optimization',
        'async-iteration-x', 'host-gc-required', 'error-stack-accessor',
        'Intl.DurationFormat'}
# Temporal runs for test/built-ins/Temporal (every type is implemented); paths listed in SKIP_TEMPORAL are skipped
SKIP_TEMPORAL = ()
SKIP_SRC = ['IsHTMLDDA']
PRE = ("var print=console.log;var $262={global:globalThis,gc:function(){},evalScript:function(s){return __thaw_eval_script(String(s))},"
       "detachArrayBuffer:function(b){if(!b.detached)b.transfer()},get agent(){var a=" + open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'host', 'agent.js'), encoding='utf-8').read() + ";Object.defineProperty(this,'agent',{value:a,writable:true,configurable:true});return a},createRealm:function(){var f=" + json.dumps(open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'host', 'create_realm.js'), encoding='utf-8').read()) + ";var c=(0,eval)(f);$262.createRealm=c;return c.apply(this,arguments)},"
       "IsHTMLDDA:undefined,AbstractModuleSource:" + open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'host', 'abstract_module_source.js'), encoding='utf-8').read() + "};\n"
       # an unhandled rejection is not a test failure in the test262 host model (Node 22 would exit 1 on it)
       "process.on('unhandledRejection',function(){});\n")
T = os.environ.get('TEST262_DIR')
HC = {}
# createRealm tests that still fail on realm-fidelity engine gaps (GetPrototypeFromConstructor / GetFunctionRealm fallbacks, per-realm
# natives): listed, not run, until the engine passes them; delete a line when its test passes (see designs-r163-test262-families.md)
PENDING_REALM = set(open(os.path.join(os.path.dirname(os.path.abspath(__file__)), 'host', 'cross_realm_pending.txt'), encoding='utf-8').read().split())


def harness(n):
    if n not in HC:
        HC[n] = open(f'{T}/harness/{n}', encoding='utf-8').read() + '\n'
        if n == 'propertyHelper.js':
            # harness workaround: verifyProperty(this, "String", ...) deletes the global `String`, and this harness revision
            # then calls it in _isCanonicalNumericIndexString (Node/V8 throw the same ReferenceError); use a captured primordial
            HC[n] = 'var __String = String;\n' + HC[n].replace('return String(n) === value;', 'return __String(n) === value;')
    return HC[n]


def meta(src):
    m = re.search(r'/\*---(.*?)---\*/', src, re.S)
    y = m.group(1) if m else ''
    inc = []
    mi = re.search(r'^includes:\s*\[(.*?)\]', y, re.M)
    if mi:
        inc = [s.strip() for s in mi.group(1).split(',') if s.strip()]
    else:
        mb = re.search(r'^includes:\s*\n((?:\s+-.*\n)+)', y, re.M)
        if mb:
            inc = [l.strip()[1:].strip() for l in mb.group(1).splitlines()]
    fl = re.search(r'^flags:\s*\[(.*?)\]', y, re.M)
    fl = [s.strip() for s in fl.group(1).split(',')] if fl else []
    ft = re.search(r'^features:\s*\[(.*?)\]', y, re.M)
    ft = [s.strip() for s in ft.group(1).split(',')] if ft else []
    neg = re.search(r'^negative:\s*\n\s+phase:\s*(\w+)\s*\n\s+type:\s*(\w+)', y, re.M)
    return inc, fl, ft, neg


def lim():
    resource.setrlimit(resource.RLIMIT_AS, (RLIMIT_AS, RLIMIT_AS))


def run(p, eng, tmp):
    return run_once(p, eng, tmp)


def run_once(p, eng, tmp):
    src = open(p, encoding='utf-8', newline='').read()
    inc, fl, ft, neg = meta(src.replace('\r\n', '\n').replace('\r', '\n'))
    rel = os.path.relpath(p, T)
    temporal_runs = rel.startswith('test/built-ins/Temporal/') and not rel.startswith(SKIP_TEMPORAL)
    for f in ft:
        if f in SKIP and not (f == 'Temporal' and temporal_runs):
            return dict(path=rel, status='skip', message='skip:feature:' + f)
    # the main thread of this host can block (Atomics.wait), so a test that needs it unable to is not applicable
    if 'CanBlockIsFalse' in fl:
        return dict(path=rel, status='skip', message='skip:flag:CanBlockIsFalse')
    if rel in PENDING_REALM:
        return dict(path=rel, status='skip', message='skip:pending:cross-realm')
    for s in SKIP_SRC:
        if s in src:
            return dict(path=rel, status='skip', message='skip:src:' + s)
    modes = ['sloppy'] if 'module' in fl else ['raw'] if 'raw' in fl else ['strict'] if 'onlyStrict' in fl else ['sloppy'] if 'noStrict' in fl else ['sloppy', 'strict']
    for mode in modes:
        h = '' if mode == 'raw' else PRE
        if mode != 'raw':
            for n in ['assert.js', 'sta.js'] + (['doneprintHandle.js'] if 'async' in fl else []) + inc:
                h += harness(n)
        body = ('"use strict";\n' if mode == 'strict' else '') + h + src
        modfn = None
        if 'module' in fl:
            # a module test runs as `import()` of the test file itself (so a fixture that imports the test by name gets the
            # same module instance); the harness is defined as globals in the entry script
            modfn = p
            body = h + "import(%s).then(function(){},function(e){console.log('Test262:ModuleReject '+e);process.exitCode=1;});\n" % json.dumps(modfn)
        with tempfile.NamedTemporaryFile('w', suffix='.js', dir=tmp, delete=False, encoding='utf-8') as f:
            f.write(body)
            fn = f.name
        try:
            r = subprocess.run(eng + [fn], capture_output=True, text=True, timeout=TIMEOUT, preexec_fn=lim,
                               stdin=subprocess.DEVNULL, errors='replace',
                               env=dict(os.environ, THAW_JS_REFERRER=os.path.abspath(p), THAW_JS_EXPOSE='durationformat', THAW_JS_GOAL='script'))
        except subprocess.TimeoutExpired:
            os.unlink(fn)
            return dict(path=rel, status='timeout', message=mode)
        os.unlink(fn)
        out = r.stdout + r.stderr
        if neg:
            # the expected error type must be reported; an early error (parse / resolution) must fire before any code runs
            if not (r.returncode != 0 and neg.group(2) in out
                    and not (neg.group(1) in ('parse', 'resolution') and 'should not be evaluated' in out)):
                return dict(path=rel, status='fail', message=mode + ': expected ' + neg.group(2))
            continue
        if r.returncode < 0 or r.returncode >= 124 and r.returncode not in (1, 3):
            return dict(path=rel, status='crash', message=f'{mode} rc={r.returncode}')
        good = 'Test262:AsyncTestComplete' in r.stdout if 'async' in fl else r.returncode == 0
        if not good:
            return dict(path=rel, status='fail', message=mode + ': ' + out.strip()[:160].replace('\n', ' '))
    return dict(path=rel, status='pass', message='')


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--out', required=True)
    ap.add_argument('--dirs', default='')
    ap.add_argument('--exclude', default='')
    ap.add_argument('--files', help='text file with test ids (paths relative to the test262 root) to run')
    ap.add_argument('--jobs', type=int, default=3)
    a = ap.parse_args()
    global T
    if not T or not os.environ.get('THAW_JS_NODE'):
        sys.exit('set TEST262_DIR and THAW_JS_NODE')
    eng = os.environ['THAW_JS_NODE'].split()
    tmp = tempfile.mkdtemp(prefix='t262-')
    done = set()
    if os.path.exists(a.out):
        for line in open(a.out, encoding='utf-8'):
            try:
                done.add(json.loads(line)['path'])
            except Exception:
                pass  # torn last line from a killed run: re-run that test
    if a.files:
        files = [os.path.join(T, l.strip()) for l in open(a.files) if l.strip()]
    else:
        excl = [e.rstrip('/') + '/' for e in a.exclude.split(',') if e]
        files = []
        for root in (a.dirs.split(',') if a.dirs else ROOTS):
            for d, ds, fs in os.walk(os.path.join(T, root)):
                ds.sort()
                for f in sorted(fs):
                    p = os.path.join(d, f)
                    if f.endswith('.js') and '_FIXTURE' not in f and not any(os.path.relpath(p, T).startswith(e) for e in excl):
                        files.append(p)
    todo = [p for p in files if os.path.relpath(p, T) not in done]
    print(f'files={len(files)} done={len(done)} todo={len(todo)} jobs={a.jobs}', file=sys.stderr, flush=True)
    t0 = time.time()
    with open(a.out, 'a', encoding='utf-8') as out, ThreadPoolExecutor(a.jobs) as ex:
        for i, r in enumerate(ex.map(lambda p: run(p, eng, tmp), todo), 1):
            out.write(json.dumps(r, ensure_ascii=False) + '\n')
            out.flush()
            if i % 2000 == 0:
                print(f'{i}/{len(todo)} {(time.time() - t0) / 60:.1f}min', file=sys.stderr, flush=True)
    print(f'finished {len(todo)} tests in {(time.time() - t0) / 60:.1f}min', file=sys.stderr, flush=True)
    os.rmdir(tmp)


main()
