const log = (...a) => console.log(...a);
log('start');
queueMicrotask(() => log('micro'));
const p = new Promise((resolve) => {
  log('executor');
  resolve(1);
});
p.then((v) => log('then', v)).then(() => log('then2')).then(() => log('then3')).then(() => log('then4'));

async function one() {
  log('one begins');
  const v = await p;
  log('one resumed', v);
  await null;
  log('one again');
  return Promise.resolve('nested');
}
one().then((v) => log(v));

async function fails() {
  await 0;
  throw new Error('bad');
}
fails().catch((e) => log('caught', e.message));

const later = async (x) => x * 2;
(async () => {
  log(await later(2), await 'plain');
  try {
    await Promise.reject('no');
  } catch (e) {
    log('await threw', e);
  } finally {
    log('fin');
  }
  log((await Promise.all([1, later(2), Promise.resolve(3)])).join());
  const settled = await Promise.allSettled([later(1), Promise.reject('r')]);
  log(settled.map((s) => s.status + ':' + (s.value || s.reason)).join());
  log(await Promise.race([new Promise(() => {}), later(5)]));
  log(await Promise.any([Promise.reject(1), later(6)]));
  try {
    await Promise.any([Promise.reject(1)]);
  } catch (e) {
    log(e.name, e.errors.join());
  }
  log(await { then: (resolve) => resolve('thenable') });
  log(await Promise.resolve(9).finally(() => log('finally ran')));
  for (const x of [1, 2]) await log('loop', x);
  class Service {
    base = 10;
    async get(n = this.base) {
      await undefined;
      return n + 1;
    }
  }
  log(await new Service().get());
})();
const { promise, resolve } = Promise.withResolvers();
promise.then((v) => log('resolved', v));
resolve(Promise.resolve('wr'));
log('end');
