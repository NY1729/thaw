exports.N = 300;
exports.run = () => { const m = new Map(), st = new Set(); for (let i = 0; i < 1000; i++) { m.set('k' + i, i); st.add(i % 100); } let s = 0; for (const [k, v] of m) s += v; return s + st.size + (m.get('k5') | 0); };
