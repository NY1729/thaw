const Ajv = require('ajv');
const ajv = new Ajv();
const v = ajv.compile({ type: 'object', required: ['id', 'name'], properties: { id: { type: 'integer', minimum: 0 }, name: { type: 'string', minLength: 1 }, tags: { type: 'array', items: { type: 'string' } } }, additionalProperties: false });
exports.N = 30000;
exports.run = (i) => (v({ id: i, name: 'x', tags: ['a', 'b'] }) ? 1 : 0) + (v({ id: -1 }) ? 1 : 0);
