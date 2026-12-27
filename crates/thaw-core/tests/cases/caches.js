// every site below runs often enough to be cached, then the thing it cached changes
const read = (o) => o.v;
const P = { v: 'proto' };
const o = Object.create(P);
console.log(read(o), read(o));
P.v = 'changed';
console.log(read(o));
o.v = 'own';
console.log(read(o), read(Object.create(P)));
delete o.v;
console.log(read(o));
delete P.v;
console.log(read(o));

const write = (o, x) => { o.w = x; return o; };
const Q = {};
console.log(write(Object.create(Q), 1).w, write(Object.create(Q), 2).w);
const R = { set w(x) { console.log('setter', x); } };
console.log(write(Object.create(R), 3).w, write(Object.create(Q), 4).w);
// a setter appears on a prototype after the store was cached
const late = {};
const S = Object.create(late);
console.log(write(Object.create(S), 5).w);
class Later {}
write(new Later(), 1);
class Sets extends Later { set w(x) { console.log('later setter', x); } }
write(new Sets(), 2);
class Base {}
class Kid extends Base {}
console.log(write(new Kid(), 6), write(new Kid(), 7));
const holder = { get v() { return this.n + 1; } };
const h = Object.create(holder);
h.n = 1;
console.log(read(h), read(h));

const len = (a) => a.length;
console.log(len([1, 2]), len('abc'), len({ length: 9 }), len([]), len(function (a, b) {}));

class C { constructor(a) { this.a = a; } m() { return this.a; } }
let t = 0;
for (let i = 0; i < 50; i++) t += new C(i).m();
console.log(t);
C.prototype.m = () => -1;
console.log(new C(1).m());
const many = [];
for (let i = 0; i < 2000; i++) many.push({ x: i, ['k' + i]: 1 }.x);
console.log(many.length, many[1999]);

// properties added by cached sites, past the inline slots and after an accessor appears anywhere
function fill(o, i) { o.a = i; o.b = i; o.c = i; o.d = i; o.e = i; o.f = i; return o; }
let filled;
for (let i = 0; i < 100; i++) filled = fill({}, i);
console.log(filled);
const unrelated = { get g() { return 0; } };
console.log(fill({}, unrelated.g), fill(filled, 1));
