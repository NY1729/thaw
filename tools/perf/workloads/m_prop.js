exports.N = 400;
exports.run = (k) => { const o = { a: k, b: 2, c: 3 }; let s = 0; for (let i = 0; i < 2000; i++) { o.a = i; o.b = o.a + o.c; s += o.b; } return s; };
