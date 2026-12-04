exports.N = 400;
exports.run = (k) => { let s = k; const mk = (k) => () => k + 1; for (let i = 0; i < 2000; i++) { s += mk(i ^ k)(); } return s; };
