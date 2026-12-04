const qs = require('qs');
exports.N = 4000;
exports.run = (i) => qs.stringify(qs.parse('a=1&b[c]=2&b[d][]=3&b[d][]=4&e=' + i + '&f%20g=h')).length;
