const { v4, v5, validate } = require('uuid');
exports.N = 8000;
exports.run = (i) => (validate(v4()) ? 1 : 0) + v5('n' + i, '6ba7b810-9dad-11d1-80b4-00c04fd430c8').length;
