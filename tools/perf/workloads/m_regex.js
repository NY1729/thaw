const t = 'The quick brown fox 123 jumps over 4567 lazy dogs at foo@bar.com. '.repeat(10);
exports.N = 600;
exports.run = () => (t.match(/\d+/g) || []).length + t.replace(/(\w+)@(\w+)\.com/g, '$2').length + (/fox\s+(\d+)/.exec(t) || [0, 0])[1].length;
