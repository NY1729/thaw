exports.N = 300;
exports.run = () => { let s = ''; for (let i = 0; i < 500; i++) s += 'ab' + i + ','; return s.split(',').length + s.replace(/a/g, 'x').length + s.toUpperCase().indexOf('B7') + s.slice(5, 90).trim().length; };
