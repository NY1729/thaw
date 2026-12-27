// offsets on both sides of a change, asked twice
var times = [0, 1710053999000, 1710054000000, 1730613599000, 1730613600000, 1710053999000];
for (var i = 0; i < 2; i++) console.log(times.map(function (t) { return new Date(t).getTimezoneOffset(); }).join(" "));
