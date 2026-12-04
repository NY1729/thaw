// `$262.agent` (test262 INTERPRETING.md "Agent"): each agent is a thaw-js worker thread that runs the agent's source in its
// own realm. The agents and the main thread share one SharedArrayBuffer "mailbox": an acknowledgement counter (broadcast
// blocks until every agent's receiveBroadcast callback has been invoked) and a ring of reports (getReport must work while
// the main thread never yields to the event loop). Evaluates to the main thread's `agent` object.
(function () {
  var RING = 1 << 14, HEAD = 0, TAIL = 1, LOCK = 2, ACKS = 3, BASE = 8;
  var mailbox = new SharedArrayBuffer((BASE + RING) * 4);
  var hdr = new Int32Array(mailbox);
  var sleeper = new Int32Array(new SharedArrayBuffer(4));
  var handles = [], expected = 0;

  // the worker half: runs before the agent's source; `$262.agent` there is built from the mailbox in workerData
  var workerPrelude = '(' + function () {
    var wt = require('worker_threads'), parentPort = wt.parentPort, data = wt.workerData;
    var RING = data.ring, ACKS = data.acks, BASE = data.base, hdr = new Int32Array(data.mailbox);
    var sleeper = new Int32Array(new SharedArrayBuffer(4));
    function lock() { while (Atomics.compareExchange(hdr, data.lock, 0, 1) !== 0) {} }
    function unlock() { Atomics.store(hdr, data.lock, 0); }
    globalThis.$262 = {
      global: globalThis,
      agent: {
        receiveBroadcast: function (cb) {
          parentPort.on('message', function (m) {
            Atomics.add(hdr, ACKS, 1);
            Atomics.notify(hdr, ACKS);
            cb(m.sab, m.id);
          });
        },
        report: function (value) {
          var s = String(value);
          lock();
          var tail = hdr[data.tail];
          hdr[BASE + (tail++ % RING)] = s.length;
          for (var i = 0; i < s.length; i++) hdr[BASE + (tail++ % RING)] = s.charCodeAt(i);
          hdr[data.tail] = tail;
          unlock();
        },
        leaving: function () { parentPort.close(); },
        sleep: function (ms) { Atomics.wait(sleeper, 0, 0, ms); },
        monotonicNow: function () { return performance.now(); }
      }
    };
    var source = data.source;
    (0, eval)(source);
  }.toString() + ')();';

  function hubWire(value) { return __thaw_worker_encode(value, [], __thaw_port_hub()); }

  return {
    start: function (source) {
      var opts = { workerData: hubWire({ mailbox: mailbox, ring: RING, acks: ACKS, base: BASE, lock: LOCK, tail: TAIL, source: String(source) }) };
      var handle = __thaw_worker_spawn(workerPrelude, JSON.stringify(opts));
      __thaw_worker_ref(handle, false);
      handles.push(handle);
    },
    broadcast: function (sab, id) {
      for (var i = 0; i < handles.length; i++) __thaw_worker_post(handles[i], hubWire({ sab: sab, id: id }));
      expected += handles.length;
      var deadline = Date.now() + 20000, seen;
      while ((seen = Atomics.load(hdr, ACKS)) < expected && Date.now() < deadline) Atomics.wait(hdr, ACKS, seen, 50);
    },
    getReport: function () {
      while (Atomics.compareExchange(hdr, LOCK, 0, 1) !== 0) {}
      var head = hdr[HEAD], tail = hdr[TAIL], out = null;
      if (head !== tail) {
        var len = hdr[BASE + (head++ % RING)], s = '';
        for (var i = 0; i < len; i++) s += String.fromCharCode(hdr[BASE + (head++ % RING)]);
        hdr[HEAD] = head;
        out = s;
      }
      Atomics.store(hdr, LOCK, 0);
      return out;
    },
    sleep: function (ms) { Atomics.wait(sleeper, 0, 0, ms); },
    monotonicNow: function () { return performance.now(); }
  };
})()
