function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
console.log(fib(20));
function counter() { let c = 0; return () => ++c; }
const a = counter(), b = counter();
console.log(a(), a(), b(), a());
const fs = [];
for (let i = 0; i < 3; i++) fs.push(() => i);
console.log(fs.map((f) => f()).join());
var vs = [];
for (var j = 0; j < 3; j++) vs.push(() => j);
console.log(vs.map((f) => f()).join());
const o = { n: 5, get2() { return this.n * 2; }, run() { return [1, 2].map((x) => x + this.n); } };
console.log(o.get2(), o.run().join(" "));
function P(x) { this.x = x; }
P.prototype.twice = function () { return this.x * 2; };
const p = new P(21);
console.log(p.twice(), p instanceof P, p.x, "x" in p, "y" in p, p.constructor === P, P.name);
const fact = function f(n) { return n <= 1 ? 1 : n * f(n - 1); };
console.log(fact(10), fact.name);
function early(a, b, c) { if (b === undefined) return "no b " + a; return c; }
console.log(early(1), early(1, 2), early(1, 2, 3, 4, 5));
function outer() { const x = "outer"; function mid() { function inner() { return x; } return inner(); } return mid(); }
console.log(outer(), hoisted());
function hoisted() { return "h"; }
function sloppy() { return this === globalThis; }
function strict() { "use strict"; return this === undefined; }
console.log(sloppy(), strict(), early.length, ((a, b) => 0).length);
function strictly() { "use strict"; try { nope = 1; } catch (e) { return e.name; } return "assigned"; }
console.log(strictly());
