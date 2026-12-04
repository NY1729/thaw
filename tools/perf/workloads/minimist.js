const mm = require('minimist');
exports.N = 12000;
exports.run = (i) => Object.keys(mm(['-a', '1', '--b=2', '--no-c', 'x', '-vvv', '--d', String(i), 'y'])).length;
