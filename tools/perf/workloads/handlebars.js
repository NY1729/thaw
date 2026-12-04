const H = require('handlebars');
const t = H.compile('<ul>{{#each items}}<li class="{{cls}}">{{name}}: {{upper v}}</li>{{/each}}</ul><p>{{title}}</p>');
H.registerHelper('upper', (s) => String(s).toUpperCase());
const items = Array.from({ length: 20 }, (_, i) => ({ cls: 'c' + (i % 3), name: 'n' + i, v: 'v' + i }));
exports.N = 1500;
exports.run = (i) => t({ items, title: 'T' + i }).length;
