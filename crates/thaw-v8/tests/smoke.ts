// `thaw build --engine=v8` smoke program (CI job `thaw-v8`): the output must equal smoke.expected.
loadScript(`
  globalThis.greet = (name, extra) => ({ message: "hello " + name, total: extra.items.reduce((a, b) => a + b, 0) });
  globalThis.engine = () => typeof process + "," + typeof Atomics;
  globalThis.fail = () => { throw new TypeError("boom"); };
`);
console.log(JSON.stringify(callDynamic("greet", JSON.parse('["v8", {"items": [1, 2, 3]}]'))));
console.log(JSON.stringify(callDynamic("Math.max", JSON.parse("[4, 9, 2]"))));
console.log(JSON.stringify(callDynamic("eval", JSON.parse('["[1, 2].map(x => x * 2)"]'))));
console.log(JSON.stringify(callDynamic("engine", JSON.parse("[]"))));
try {
  callDynamic("fail", JSON.parse("[]"));
} catch (error) {
  console.log(error.name + ": " + error.message);
}
// an uncaught JavaScript error ends the program like any other (exit status 1)
callDynamic("fail", JSON.parse("[]"));
