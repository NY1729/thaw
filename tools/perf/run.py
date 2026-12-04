#!/usr/bin/env python3
"""tools/perf/run.py --thaw <thaw-js-node> [--reps 5] [--only a,b] [--json out.json]
Runs each out/<w>.js under node and thaw-js-node; per workload: loop ms (median), startup ms (PERF_N=0 wall),
max RSS (KiB), ratios thaw/node; geometric means. Back-to-back A/B per workload."""
import argparse, json, math, os, resource, statistics, subprocess, sys, time
D = os.path.dirname(os.path.abspath(__file__))
def run(cmd, env):
    t = time.time(); p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    out, err = p.communicate(); wall = (time.time() - t) * 1000
    ru = resource.getrusage(resource.RUSAGE_CHILDREN)  # monotonic max; use wait4 below instead
    return p.returncode, out.decode(), err.decode(), wall
def run4(cmd, env):
    t = time.time(); p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    out, err = p.stdout.read(), p.stderr.read()
    _, st, ru = os.wait4(p.pid, 0); wall = (time.time() - t) * 1000
    return os.waitstatus_to_exitcode(st), out.decode(), err.decode(), wall, ru.ru_maxrss
def measure(cmd, name, reps, env):
    loops, rss, chk, start = [], [], None, []
    for _ in range(reps):
        rc, out, err, wall, mr = run4(cmd + [f"{D}/out/{name}.js"], {**env})
        try: j = json.loads(out.strip().splitlines()[-1])
        except Exception: return None, (err or out)[-300:]
        loops.append(j["ms"] / max(j["n"], 1)); rss.append(mr); chk = j["chk"]
    s = []
    for _ in range(max(2, reps // 2)):
        rc, out, err, wall, mr = run4(cmd + [f"{D}/out/{name}.js"], {**env, "PERF_N": "0"}); s.append(wall)
    return dict(ms_per_iter=statistics.median(loops), spread=(max(loops) - min(loops)) / statistics.median(loops), rss=statistics.median(rss), startup=statistics.median(s), chk=chk), None
def gm(xs): return math.exp(sum(math.log(x) for x in xs) / len(xs)) if xs else float("nan")
ap = argparse.ArgumentParser(); ap.add_argument("--thaw", required=True); ap.add_argument("--node", default="node")
ap.add_argument("--reps", type=int, default=5); ap.add_argument("--only"); ap.add_argument("--json"); ap.add_argument("--nonode")
a = ap.parse_args()
names = sorted(f[:-3] for f in os.listdir(D + "/out") if f.endswith(".js") and not f.endswith(".entry.js"))
if a.only: names = [n for n in names if n in a.only.split(",")]
env = dict(os.environ, TZ="UTC")
res = {}
ref = json.load(open(a.nonode)) if a.nonode else {}
print(f"{'workload':12} {'node ms/it':>10} {'thaw ms/it':>10} {'x':>7} {'spread':>6} | {'node RSS':>8} {'thaw RSS':>8} {'x':>5} | {'start n':>7} {'start t':>7}")
sp, sm, ss = [], [], []
for n in names:
    nd = ref.get(n)
    if nd is None: nd, e = measure([a.node], n, a.reps, env)
    th, e2 = measure([a.thaw], n, a.reps, env)
    if not nd or not th: print(f"{n:12} FAILED {e2 if not th else ''}"); continue
    if th["chk"] != nd["chk"]: print(f"{n:12} CHECKSUM MISMATCH node={nd['chk']} thaw={th['chk']}")
    res[n] = dict(node=nd, thaw=th)
    r = th["ms_per_iter"] / nd["ms_per_iter"]; m = th["rss"] / nd["rss"]; sp.append(r); sm.append(m); ss.append(th["startup"] / nd["startup"])
    print(f"{n:12} {nd['ms_per_iter']:10.4f} {th['ms_per_iter']:10.4f} {r:7.1f} {th['spread']*100:5.0f}% | {nd['rss']/1024:7.0f}M {th['rss']/1024:7.0f}M {m:5.1f} | {nd['startup']:7.0f} {th['startup']:7.0f}")
print(f"GEOMEAN speed ratio (thaw/node time) {gm(sp):.2f}   RSS ratio {gm(sm):.2f}   startup ratio {gm(ss):.2f}   worst {max(sp):.1f}")
if a.json: json.dump(res, open(a.json, "w"), indent=1)
