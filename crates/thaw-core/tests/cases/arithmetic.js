console.log(1 + 2 * 3 - 4 / 8, 7 % 3, -7 % 3, 2 ** 10, 0.1 + 0.2, 1 / 0, -1 / 0, 0 / 0);
console.log(2147483647 + 1, -2147483648 - 1, 1e21, 1e-7, 123456789 * 987654321);
console.log(1 < 2, 2 <= 1, "a" < "b", "10" < "9", 10 < 9, NaN < 1, NaN >= 1);
console.log(1 == "1", 1 === "1", null == undefined, null === undefined, null == 0, NaN == NaN);
console.log(5 & 3, 5 | 3, 5 ^ 3, ~5, 1 << 31, -8 >> 1, -8 >>> 28);
console.log("a" + 1, 1 + "a", 1 + 2 + "a", "5" - 2, "5" * "2", +"  42  ", -"x");
console.log(typeof 1, typeof "s", typeof true, typeof undefined, typeof null, typeof {}, typeof [], typeof console.log, typeof nothing);
console.log(!0, !!"", !!"0", null ?? "d", 0 ?? "d", 0 || "e", 1 && "f");
console.log(Math.floor(-1.5), Math.round(-2.5), Math.round(2.5), Math.max(1, 3, 2), Math.min(), -0, Math.max(-0, 0));
