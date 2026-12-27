class Point {
  count = 0;
  label = 'p';
  static origin = 'o';
  static make(x) { return new this(x, x); }
  constructor(x, y) { this.x = x; this.y = y; }
  get len() { return Math.sqrt(this.x * this.x + this.y * this.y); }
  toString() { return `(${this.x}, ${this.y})`; }
}
const p = new Point(3, 4);
console.log(p.len, `${p}`, p.count, Point.origin, Point.make(2).toString());
console.log(p);
console.log(p instanceof Point, Object.keys(p), typeof Point, Point.name, p.constructor.name);
class Point3 extends Point {
  z = this.x + this.y;
  constructor(x, y) { super(x, y); this.sum = this.z; }
  toString() { return 'P3' + super.toString(); }
  static make(x) { const r = super.make(x); return r; }
}
const q = new Point3(1, 2);
console.log(q.toString(), q.z, q.sum, q.len > 2, q instanceof Point, Point3.origin);
console.log(Point3.make(1).toString());
console.log(q);
class Empty {}
class Sub extends Point3 {}
console.log(new Empty(), new Sub(5, 6).toString());
class MyError extends Error {
  constructor(msg) { super(msg); this.name = 'MyError'; }
}
try { throw new MyError('bad'); } catch (e) {
  console.log(e.message, e.name, e instanceof MyError, e instanceof Error, String(e));
}
try { Point(1); } catch (e) { console.log(e instanceof TypeError, e.message); }
class Late extends Empty { constructor() { try { this.x = 1; } catch (e) { console.log(e.name); } super(); } }
new Late();
class Twice extends Empty { constructor() { super(); super(); } }
try { new Twice(); } catch (e) { console.log(e.name, e.message); }
class Never extends Empty { constructor() {} }
try { new Never(); } catch (e) { console.log(e.name); }
function Old(v) { this.v = v; }
class New extends Old { get w() { return this.v + 1; } }
console.log(new New(1).w);
const Anon = class {};
const obj = { K: class {} };
console.log(Anon.name, obj.K.name);
class Counter {
  static n = 0;
  static inc() { Counter.n++; return Counter; }
}
console.log(Counter.inc().inc().n);
const lit = { greet() { return 'base'; } };
const derived = { __x: 1, greet() { return 'x'; } };
console.log(lit.greet(), derived.greet());
class Temp { ['comp' + 'uted']() { return 1; } }
console.log(new Temp().computed());
{
  const scale = 3;
  const helper = (x) => x * scale;
  class Made {
    size = scale;
    constructor(n) {
      this.value = helper(n);
    }
  }
  const made = new Made(2);
  console.log(made.value, made.size);
}
