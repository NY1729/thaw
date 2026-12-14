import assert from "node:assert";
import util from "node:util";

class Base { [k: string]: any; constructor() { this["a"] = 1; } }
class Derived extends Base { x: number = 2; constructor() { super(); this["b"] = 3; } }
class Own { [k: string]: string | number; tag: string = "t"; }
class Nums { [k: string]: number; }
class Plain { v: number = 1; get g(): number { return 5; } m(): number { return 2; } }
class Holder { [k: string]: any; items: Bag[] = []; }
class Bag { [k: string]: any; }

function main(): void {
  const d = new Derived();
  d["c"] = 4;
  console.log(JSON.stringify(d), Object.keys(d), d);

  const o = new Own();
  o["n"] = 1; o["s"] = "two";
  console.log(JSON.stringify(o), o["n"], o["s"], o.tag, Object.entries(o));

  const nums = new Nums();
  nums["1"] = 1; nums["b"] = 2;
  console.log(Object.keys(nums), Object.values(nums), nums);

  const h = new Holder();
  const inner = new Bag();
  inner["k"] = [1, 2];
  h.items.push(inner);
  h["dyn"] = inner;
  console.log(JSON.stringify(h), [inner], { wrapped: inner });

  const a = new Bag(); a["x"] = 1; a["y"] = 2;
  const b = new Bag(); b["y"] = 2; b["x"] = 1;
  assert.deepStrictEqual(a, b);
  console.log(util.isDeepStrictEqual(a, b), Object.keys(a), Object.keys(b));
  b["z"] = 3;
  console.log(util.isDeepStrictEqual(a, b));

  const keyed = new Bag();
  keyed["constructor"] = 1;
  keyed["toString"] = "ts";
  keyed["hasOwnProperty"] = 3;
  console.log(Object.keys(keyed), JSON.stringify(keyed), keyed["constructor"], keyed["toString"]);

  const frozen = new Bag();
  frozen["f"] = 1;
  Object.freeze(frozen);
  try { frozen["f"] = 2; } catch (e) { console.log("frozen write", (e as Error).name, (e as Error).message); }
  try { frozen["g"] = 2; } catch (e) { console.log("frozen add", (e as Error).name, (e as Error).message); }
  console.log(Object.isFrozen(frozen), frozen["f"], Object.keys(frozen));
  const sealed = new Bag();
  sealed["s"] = 1;
  Object.seal(sealed);
  sealed["s"] = 5;
  try { sealed["t"] = 2; } catch (e) { console.log("sealed add", (e as Error).name, (e as Error).message); }
  console.log(sealed["s"], Object.keys(sealed));

  const desc = Object.getOwnPropertyDescriptor(a, "x");
  console.log(desc);
  const p = new Plain();
  console.log(JSON.stringify(p), Object.keys(p), p);
}
