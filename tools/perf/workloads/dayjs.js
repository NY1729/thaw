const dayjs = require('dayjs');
exports.N = 8000;
exports.run = (i) => dayjs(1700000000000 + i * 86400000).add(3, 'day').startOf('month').format('YYYY-MM-DD HH:mm:ss').length + dayjs('2024-03-05').diff('2023-01-01', 'day');
