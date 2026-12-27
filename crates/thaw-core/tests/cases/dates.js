const d = new Date(Date.UTC(2026, 11, 27, 8, 5, 9, 7));
console.log(d.getTime(), d.toISOString(), d.toUTCString(), JSON.stringify({ d }), d);
console.log(d.getFullYear(), d.getMonth(), d.getDate(), d.getDay(), d.getHours(), d.getMinutes(), d.getSeconds(), d.getMilliseconds());
console.log(d.getTimezoneOffset(), String(d));
console.log('' + d, d.toDateString(), d.toTimeString());
console.log(d - new Date(0), +d, d > new Date(0), typeof Date.now(), Date.now() > d.getTime() - 1e12);
console.log(new Date(2024, 1, 29).toISOString(), new Date(2023, 1, 29).getDate(), new Date(99, 0).getFullYear());
for (const s of [
  '2024-02-29',
  '2024-02-29T12:34:56.789Z',
  '2024-02-29T12:34:56+09:00',
  '2024-02-29T12:34',
  '2024',
  'Thu, 29 Feb 2024 12:34:56 GMT',
  'not a date',
  '2024-13-01',
]) {
  console.log(Date.parse(s));
}
console.log(String(new Date('x')), new Date(NaN).getTime(), new Date(8.64e15 + 1).valueOf(), new Date(null).getTime());
const e = new Date(d);
e.setMonth(14, 40);
console.log(e.toISOString());
e.setUTCHours(-1);
console.log(e.toISOString(), e.getTime() === new Date(e).getTime());
e.setFullYear(-5);
console.log(e.toISOString(), new Date(1e14).toISOString());
console.log(Object.prototype.toString.call(d), d instanceof Date, typeof Date(), Object.keys(d).length);
class Mine extends Date {
  day() {
    return this.getUTCDate();
  }
}
console.log(new Mine(0).day(), new Mine(0) instanceof Date);
console.log(`${{ [Symbol.toPrimitive]: (hint) => hint }}`, { [Symbol.toPrimitive]: (hint) => hint } + '');
