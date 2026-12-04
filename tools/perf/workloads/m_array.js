exports.N = 300;
exports.run = () => { const a = []; for (let i = 0; i < 1000; i++) a.push(i); return a.map((x) => x * 2).filter((x) => x % 3).reduce((p, c) => p + c, 0) + a.indexOf(500) + a.slice(10, 50).length; };
