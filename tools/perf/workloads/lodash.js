const _ = require('lodash');
const data = _.range(200).map((i) => ({ id: i, g: i % 7, v: (i * 37) % 101, s: 'k' + i }));
exports.N = 400;
exports.run = () => {
  const g = _.groupBy(data, 'g');
  const r = _.chain(data).filter((d) => d.v > 20).map((d) => d.v * 2).sortBy().take(50).sum().value();
  return r + _.keys(g).length + _.uniqBy(data, 'v').length + _.cloneDeep(data[3]).id;
};
