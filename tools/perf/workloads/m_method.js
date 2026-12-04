class P { constructor(x) { this.x = x; } get dbl() { return this.x * 2; } add(y) { return this.x + y; } }
exports.N = 400;
exports.run = (k) => { const p = new P(k); let s = 0; for (let i = 0; i < 2000; i++) { s += p.add(i) + p.dbl; } return s; };
