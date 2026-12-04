// bundled with a workload by build.sh; PERF_N overrides the iteration count (0 = startup only)
const w = require('__WORKLOAD__');
const now = () => Number(process.hrtime.bigint()) / 1e6;
(async () => {
  const n = process.env.PERF_N !== undefined ? +process.env.PERF_N : w.N;
  if (w.setup) await w.setup();
  let chk = 0;
  const warm = Math.min(n, Math.max(1, n / 10 | 0));
  for (let i = 0; i < warm; i++) chk += +(await w.run(i)) || 0;
  const t0 = now();
  for (let i = 0; i < n; i++) chk += +(await w.run(i)) || 0;
  const ms = now() - t0;
  console.log(JSON.stringify({ n, ms, chk }));
})();
