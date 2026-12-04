const { z } = require('zod');
const S = z.object({ id: z.number().int(), name: z.string().min(1), tags: z.array(z.string()), nested: z.object({ a: z.boolean(), b: z.string().optional() }) });
exports.N = 4000;
exports.run = (i) => S.parse({ id: i, name: 'n' + i, tags: ['a', 'b', 'c'], nested: { a: true } }).id;
