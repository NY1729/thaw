// JavaScript call arity: surplus arguments are evaluated (left to right) and ignored, missing ones are
// `undefined`, for every kind of user callee. Expected output was produced by Node 22 running the same program.
#[test]
fn javascript_calls_accept_surplus_and_missing_arguments() {
    let source = r#"const log = [];
const t = (n) => { log.push(n); return n; };
function two(a, b) { return [a, b]; }
let x = 1;
console.log(two(x, x++, t(3), log.push(4)), log, x);

class Counter {
  constructor(start) { this.n = start; }
  add(a) { this.n += a; return this.n; }
  static of(v) { return v; }
}
let k = 1;
const c = new Counter(10, k++);
console.log(c.add(1, k++), Counter.of(5, k++), k);

const arrow = () => 'arrow';
console.log(arrow(1, 2), (function (p) { return p; })('iife', 'extra'));
const maybe = k > 0 ? (z) => z : undefined;
console.log(maybe?.(7, k++), k);

function visit(cb) { cb(1, 2); cb(); }
visit(() => console.log('no params'));
visit((v) => console.log('one', v));

const o = { pick(v, key) { return key === undefined ? v : key; }, arrow: (v, key) => [v, key] };
console.log(o.pick(1), o.pick(1, 2), o.arrow(1), o.arrow());

function outer() {
  function inner(a, b) { return [a, b]; }
  const nested = (p, q) => [p, q];
  return [inner(1), inner(), inner(1, 2, t(8)), nested(9), nested(9, 8, 7)];
}
console.log(outer(), log);
"#;
    assert_eq!(
        build_and_run_js("javascript_call_arity", "main.mjs", source, None),
        "[ 1, 1 ] [ 3, 4 ] 2\n11 5 4\narrow iife\n7 5\nno params\nno params\none 1\none undefined\n\
1 2 [ 1, undefined ] [ undefined, undefined ]\n[\n  [ 1, undefined ],\n  [ undefined, undefined ],\n  \
[ 1, 2 ],\n  [ 9, undefined ],\n  [ 9, 8 ]\n] [ 3, 4, 8 ]\n"
    );
}
