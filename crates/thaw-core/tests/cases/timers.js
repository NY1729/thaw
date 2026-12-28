// the gaps are wide: under GC stress everything is slow
const log = [];
setTimeout(() => log.push('b'), 600);
setTimeout((x, y) => log.push('a' + x + y), 1, 1, 2);
const gone = setTimeout(() => log.push('cleared'), 5);
clearTimeout(gone);
clearTimeout(+setTimeout(() => log.push('by number'), 5));
clearTimeout(undefined);
let ticks = 0;
const every = setInterval(function () {
  log.push('tick' + ++ticks);
  if (ticks === 3) clearInterval(this);
}, 2);
setTimeout(() => {
  Promise.resolve().then(() => log.push('job after first'));
  setImmediate(() => log.push('immediate'));
  log.push('first');
}, 900);
setTimeout(() => log.push('second'), 900);
setTimeout(() => console.log('never'), 100000).unref();
Promise.resolve().then(() => log.push('job'));
log.push('script');
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
(async () => {
  await wait(1200);
  console.log(log.join(' '));
  try {
    setTimeout('no', 1);
  } catch (e) {
    console.log(e.name);
  }
  console.log(every.hasRef(), typeof +every, typeof setImmediate, clearImmediate(setImmediate(() => console.log('no'))));
})();
