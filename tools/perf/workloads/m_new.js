function Pt(x, y) { this.x = x; this.y = y; }
class V { constructor(a) { this.a = a; this.b = a + 1; this.c = 2; } sum() { return this.a + this.b + this.c; } }
exports.N = 400;
exports.run = (k) => { let s = k; for (let i = 0; i < 1000; i++) { const p = new Pt(i, k); const v = new V(i); const o = { x: i, y: k }; o.z = i; s += p.x + p.y + v.sum() + o.z; } return s; };
