const { marked } = require('marked');
const md = '# Title\n\nSome *emph* and **strong** text with `code` and a [link](http://x.y).\n\n- a\n- b\n- c\n\n```js\nlet x = 1;\n```\n\n> quote\n\n1. one\n2. two\n';
exports.N = 800;
exports.run = () => marked.parse(md).length;
