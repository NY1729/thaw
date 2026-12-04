const ejs = require('ejs');
const t = ejs.compile('<% items.forEach(function(it){ %><li><%= it.name %> <%- it.v %></li><% }) %><h1><%= title %></h1>');
const items = Array.from({ length: 20 }, (_, i) => ({ name: 'n' + i, v: 'v' + i }));
exports.N = 3000;
exports.run = (i) => t({ items, title: 'T' + i }).length;
