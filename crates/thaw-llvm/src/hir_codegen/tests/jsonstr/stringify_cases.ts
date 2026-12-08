function main(): void {
  const p = (label: string, f: () => any) => {
    try { console.log(label, f()); } catch (e: any) { console.log(label, "throws", e.name); }
  };
  const d: any = JSON.parse('{"b":[1,2.5,{"c":null}],"a":"x\\"y\\n\\u00e9","n":-1.5e-7,"big":1e21,"i":123456789012,"t":true,"u":"ü😀","f":0.1}');
  p("plain", () => JSON.stringify(d));
  const ord: any = JSON.parse('{"2":"b","z":0,"1":"a","10":"c"}');
  p("order", () => JSON.stringify(ord));
  for (const t of ['{}', '[]', '""', '0', 'null', 'true', '[[],{}]', '-0', '1e-7', '1e20', '123456789012345680000', '1e21', '999999999999999900000', '-123456789012345680000', '5e-324', '1.7976931348623157e308', '0.000001', '9007199254740993', '[1.0,2.50]']) {
    const v: any = JSON.parse(t);
    p("lit " + t, () => JSON.stringify(v));
  }
  p("space2", () => JSON.stringify(d, null, 2));
  p("spaceStr", () => JSON.stringify(d, null, "--"));
  p("space20", () => JSON.stringify(d, null, 20));
  p("space0", () => JSON.stringify(d, null, 0));
  p("spaceEmpty", () => JSON.stringify(d, null, ""));
  p("keys", () => JSON.stringify(d, ["a", "c", "b"]));
  p("keysSpace", () => JSON.stringify(d, ["a", "b"], 1));
  p("keysSpaceStr", () => JSON.stringify(d, ["a", "b"], "\t"));
  const m: any = JSON.parse('{"a":1,"arr":[1,2],"o":{"k":"v"}}');
  m.x = [1, { y: 2 }];
  delete m.a;
  m.arr.push(3);
  m.o.k = "w";
  p("mutated", () => JSON.stringify(m));
  const tj: any = { toJSON() { return { k: 1 }; } };
  p("toJSON", () => JSON.stringify(tj));
  const nested: any = { a: { toJSON() { return "inner"; } }, b: 2 };
  p("nestedToJSON", () => JSON.stringify(nested));
  const big: any = BigInt(5);
  p("bigint", () => JSON.stringify(big));
  const und: any = { a: undefined, b: [undefined, 1], c: () => 1 };
  p("undefined", () => JSON.stringify(und));
  const dt: any = { d: new Date(0) };
  p("date", () => JSON.stringify(dt));
  const nz: any = [-0, 0, NaN, Infinity];
  p("negzero", () => JSON.stringify(nz));
  const lone: any = JSON.parse('"\\ud800x"');
  p("lone", () => JSON.stringify(lone));
  const z: any = undefined;
  p("topundef", () => String(JSON.stringify(z)));
  const cyc: any = { a: 1 };
  cyc.self = cyc;
  p("cycle", () => JSON.stringify(cyc));
  const sk: any = { a: 1, [Symbol("k")]: 2 };
  p("symkey", () => JSON.stringify(sk));
  const ms: any = { m: new Map([[1, 2]]), s: new Set([1]) };
  p("mapset", () => JSON.stringify(ms));
  const holes: any = new Array(3);
  p("holes", () => JSON.stringify(holes));
  const proto: any = Object.create({ inherited: 1 });
  proto.own = 2;
  p("proto", () => JSON.stringify(proto));
  const strs: any = { s: "tab\there", q: "\"\\/", c: "\u0001\u001f" };
  p("escapes", () => JSON.stringify(strs));
  const deep: any = JSON.parse("[".repeat(50) + "1" + "]".repeat(50));
  p("deep", () => JSON.stringify(deep).length.toString());
  p("replacerFn", () => JSON.stringify(d, (k: string, v: any) => (typeof v === "number" ? v * 2 : v)));
}
