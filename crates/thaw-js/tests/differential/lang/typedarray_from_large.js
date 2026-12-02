// TypedArray.from of an array or typed array source (large sources must not walk the iterator protocol per element)
const big = Buffer.alloc(2000000, 3);
const copy = Uint8Array.from(big);
console.log(copy.length, copy[0], copy[1999999], copy instanceof Uint8Array);
console.log(Float64Array.from(new Array(200000).fill(1.5)).length);
console.log(Array.from(Uint8Array.from([1, 2, 300, -1])));
console.log(Array.from(Uint8Array.from(new Uint8Array([1, 2, 3]), (v) => v * 2)));
console.log(Array.from(Int16Array.from(new Uint8Array([5, 6]))));
const proto = new Uint8Array([7, 8]);
proto[Symbol.iterator] = function* () { yield 9; };
console.log(Array.from(Uint8Array.from(proto)));
class MyArray extends Array {}
const sub = MyArray.from(Buffer.alloc(300000, 1));
console.log(sub.length, sub instanceof MyArray, sub[299999], Object.keys(sub).length);
