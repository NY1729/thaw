// offsets on both sides of a change, asked twice
var times = [0, 1710053999000, 1710054000000, 1730613599000, 1730613600000, 1710053999000];
for (var i = 0; i < 2; i++) console.log(times.map(function (t) { return new Date(t).getTimezoneOffset(); }).join(" "));
var made = []; for (var i = 0; i < 80; i++) made.push(new Date(2024, i % 12, i % 28 + 1, i % 24).getTimezoneOffset()); console.log(made.join());
console.log(Date.UTC(99), Date.UTC(2024, 1), new Date(2024, 2, 10, 2, 30).getHours());
