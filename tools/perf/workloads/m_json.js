const o = { a: [1, 2, 3, { b: 'str', c: null, d: true }], e: { f: 1.5, g: 'x'.repeat(20) }, h: Array.from({ length: 30 }, (_, i) => ({ i, n: 'n' + i })) };
const t = JSON.stringify(o);
exports.N = 800;
exports.run = () => JSON.stringify(JSON.parse(t)).length;
