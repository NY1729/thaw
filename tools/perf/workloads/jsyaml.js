const y = require('js-yaml');
const doc = 'a: 1\nb:\n  - x\n  - y: [1,2,3]\n  - {k: v, n: null}\nc: "str"\nd: 2024-01-02\ne: |\n  multi\n  line\n';
exports.N = 1500;
exports.run = () => y.dump(y.load(doc)).length;
