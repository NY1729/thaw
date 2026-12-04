const s = require('semver');
exports.N = 8000;
exports.run = (i) => (s.satisfies('1.' + (i % 20) + '.3', '^1.2.0 || >=2.0.0') ? 1 : 0) + s.compare('1.2.' + (i % 9), '1.2.3') + s.inc('1.2.3', 'minor').length + (s.gt('2.0.0-beta.' + (i % 5), '2.0.0-alpha') ? 1 : 0);
