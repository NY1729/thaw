// lookups on objects with many keys, while they change
var o = {}; for (var i = 0; i < 40; i++) o["k" + i] = i;
function sum() { var t = 0; for (var i = 0; i < 40; i++) t += o["k" + i] || 0; return t; }
for (var i = 0; i < 20; i++) sum();
console.log(sum(), o.k39, o.nope, "k7" in o);
delete o.k7; o.extra = 1; for (var i = 0; i < 20; i++) sum(); console.log(sum(), o.k7, o.k8, o.extra, "k7" in o, Object.keys(o).length);
Object.defineProperty(o, "k9", { get: function () { return 100; } }); console.log(sum(), o.k9);
