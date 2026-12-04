const yup = require('yup');
const S = yup.object({ id: yup.number().required().integer(), name: yup.string().required().min(1), tags: yup.array().of(yup.string()) });
exports.N = 600;
exports.run = (i) => S.validateSync({ id: i, name: 'n', tags: ['a', 'b'] }).id;
