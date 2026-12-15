class Bag { [k: string]: any; }
class Counts { [k: string]: number; }
class Named { name: string = "n"; [k: string]: any; constructor() { this["tag"] = "t"; } }
class Sub extends Bag { own: number = 1; }

function main(): void {
  const lone = String.fromCharCode(0xd83d);
  const c = new Bag();
  c[lone] = 7;
  console.log(JSON.stringify(c), c[lone]);

  const b = new Bag();
  const name = "k" + String(1);
  b[name] = 7;
  b["lit"] = 8;
  b.dot = 9;
  b[5] = "five";
  console.log(JSON.stringify(b), b[name], b["lit"], b.dot, b["5"], b[5], b["nope"], b.nope);
  console.log(b);

  const o = new Bag();
  o["10"] = "a"; o["2"] = "b"; o.z = 1; o["a"] = 2; o["-1"] = 3;
  console.log(JSON.stringify(o), Object.keys(o).join(","));
  console.log(Object.entries(o), Object.values(o));
  for (const key in o) console.log("in", key, o[key]);

  const counts = new Counts();
  for (const w of ["x", "y", "x", "z", "x"]) { counts[w] = (counts[w] || 0) + 1; }
  counts["y"] += 10;
  counts["z"]++;
  console.log(JSON.stringify(counts), counts["x"], counts["nope"], Object.keys(counts));

  const n = new Named();
  const k = "name";
  n[k] = "renamed";
  n["extra"] = 1;
  console.log(JSON.stringify(n), n.name, n[k], n["tag"], n["extra"]);
  console.log(n);
  console.log(Object.keys(n), Object.values(n));

  const s = new Sub();
  s["q"] = 3;
  console.log(JSON.stringify(s), s.own, s["q"], Object.keys(s));
  console.log(s);

  console.log("z" in o, "2" in o, o.hasOwnProperty("z"), "nope" in o, Object.hasOwn(o, "a"), Object.hasOwn(o, "nope"));
  console.log(delete o["z"], delete o["missing"], Object.keys(o));
  console.log({ ...o }, Object.assign({}, o));
  const target = new Bag();
  Object.assign(target, { p: 1, q: "two" });
  console.log(Object.keys(target), JSON.stringify(target));
  console.log(structuredClone(o));
}
