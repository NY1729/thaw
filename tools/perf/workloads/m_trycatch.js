exports.N = 300;
exports.run = () => { let s = 0; for (let i = 0; i < 500; i++) { try { if (i % 5 === 0) throw new Error('e' + i); s += i; } catch (e) { s += e.message.length; } finally { s++; } } return s; };
