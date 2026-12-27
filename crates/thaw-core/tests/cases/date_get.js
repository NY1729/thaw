var d = new Date(Date.UTC(2024, 2, 9, 23, 30, 15, 7)), bad = new Date(NaN);
var names = ["FullYear", "Month", "Date", "Day", "Hours", "Minutes", "Seconds", "Milliseconds"];
for (var i = 0; i < 20; i++) if (i == 19) console.log(names.map(n => d["get" + n]() + "/" + d["getUTC" + n]()).join(" "), bad.getDate(), bad.getUTCDay(), bad.getTime());
try { Date.prototype.getDate.call({}); } catch (e) { console.log(e.name, e.message); }
