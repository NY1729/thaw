var d = new Date(Date.UTC(2024, 2, 9, 23, 30, 15, 7)), bad = new Date(NaN);
var names = ["FullYear", "Month", "Date", "Day", "Hours", "Minutes", "Seconds", "Milliseconds"];
for (var i = 0; i < 20; i++) if (i == 19) console.log(names.map(n => d["get" + n]() + "/" + d["getUTC" + n]()).join(" "), bad.getDate(), bad.getUTCDay(), bad.getTime());
try { Date.prototype.getDate.call({}); } catch (e) { console.log(e.name, e.message); }
// setters take the other fields apart and put them together again
var when = new Date(Date.UTC(2023, 10, 30, 23, 59, 58, 7)), seen = [];
for (var step of [["setUTCDate", 32], ["setUTCMonth", 14], ["setUTCHours", -1, 70], ["setMilliseconds", 1001], ["setFullYear", 2000, 1, 29]]) { when[step[0]](...step.slice(1)); seen.push(when.toISOString()); }
console.log(seen.join(), new Date(NaN).setDate(1), new Date(-1).toISOString());
