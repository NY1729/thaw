let s = 0, i = 0;
while (true) { i++; if (i % 2) continue; if (i > 10) break; s += i; }
console.log(s, i);
let d = 0; do { d++; } while (d < 5); console.log(d);
outer: for (let x = 0; x < 3; x++) { for (let y = 0; y < 3; y++) { if (y === 2) continue outer; if (x === 2) break outer; s += 100 * x + y; } }
console.log(s);
function pick(v) { switch (v) { case 1: return "one"; case "1": return "string"; default: return "other"; case 3: case 4: return "three-four"; } }
console.log(pick(1), pick("1"), pick(3), pick(4), pick(9));
let t = ""; switch (2) { case 1: t += "a"; case 2: t += "b"; case 3: t += "c"; break; case 4: t += "d"; } console.log(t);
let n = 5; n += 2; n *= 3; n -= 1; n ||= 9; n &&= n + 1; let u; u ??= "set"; console.log(n, u);
const arr = [1, 2, 3]; arr[1]++; arr[0] += 10; const obj = { k: { v: 1 } }; obj.k.v--; obj["k"]["w"] = 2;
console.log(arr.join(), obj.k.v, obj.k.w, delete obj.k.w, obj.k.w);
console.log(`n=${n} arr=${arr} obj=${obj}`);
function order() { let a = 1; const b = a + (a = 10); let c = 2; c += (c = 5); let i = 3; const j = i++ + i; i += i++; let s = "1"; s++; return [b, c, j, i, s].join(); }
console.log(order());
