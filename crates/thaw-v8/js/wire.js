// Calls a global by dotted name with graph-wire arguments; returns a graph wire.
// S0 covers primitives and plain arrays/objects.
(function (name, wire) {
  const { root, nodes } = JSON.parse(wire);
  const memo = [];
  const decode = (t) => {
    if ("v" in t) return t.v;
    if ("u" in t) return undefined;
    if ("nf" in t) return Number(t.nf);
    if ("bi" in t) return BigInt(t.bi);
    const i = t.r;
    if (i in memo) return memo[i];
    const node = nodes[i];
    if (node && node.a) {
      const out = (memo[i] = []);
      for (const item of node.a) out.push(decode(item));
      return out;
    }
    if (node && node.o) {
      const out = (memo[i] = {});
      for (const [key, value] of node.o) {
        Object.defineProperty(out, key, { value: decode(value), writable: true, enumerable: true, configurable: true });
      }
      return out;
    }
    throw new Error("thaw-v8 S0: unsupported argument " + JSON.stringify(node ?? t));
  };

  let self;
  let callee = globalThis;
  for (const part of name.split(".")) {
    self = callee;
    callee = callee?.[part];
  }
  if (typeof callee !== "function") throw new TypeError(name + " is not a function");
  const result = Reflect.apply(callee, self, decode(root));

  const out = [];
  const seen = new Map();
  const encode = (v) => {
    switch (typeof v) {
      case "undefined": return { u: 1 };
      case "boolean":
      case "string": return { v };
      case "number":
        if (Object.is(v, -0)) return { nf: "-0" };
        return Number.isFinite(v) ? { v } : { nf: String(v) };
      case "bigint": return { bi: String(v) };
    }
    if (v === null) return { v };
    if (seen.has(v)) return { r: seen.get(v) };
    const proto = Object.getPrototypeOf(v);
    const array = Array.isArray(v);
    if (typeof v !== "object" || (!array && proto !== Object.prototype && proto !== null)) {
      throw new TypeError("thaw-v8 S0: only primitives and plain arrays/objects can be returned");
    }
    const index = out.length;
    seen.set(v, index);
    out.push(null);
    out[index] = array
      ? { a: Array.from(v, encode) }
      : { o: Object.keys(v).map((k) => [k, encode(v[k]), 7]) };
    return { r: index };
  };
  const encoded = encode(result);
  return JSON.stringify({ root: encoded, nodes: out, leases: [], napiLeases: [] });
})
