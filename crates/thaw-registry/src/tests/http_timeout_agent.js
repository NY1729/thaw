var http = require('node:http');
module.exports = async function () {
  var out = [];
  function thrown(fn) { try { fn(); return 'no throw'; } catch (e) { return e.code + ':' + e.name + ':' + e.message; } }
  out.push([
    thrown(function () { new http.Agent({ maxTotalSockets: 'test' }); }),
    thrown(function () { new http.Agent({ maxSockets: 0 }); }),
    thrown(function () { new http.Agent({ maxTotalSockets: NaN }); }),
    typeof new http.Agent({ maxTotalSockets: Infinity }),
    thrown(function () { http.request({ agent: true }); }),
    thrown(function () { http.request({ agent: 'agent' }); }),
  ]);

  var warnings = [];
  process.on('warning', function (w) { warnings.push(w.name); });
  var server = http.createServer(function (req, res) { res.end('ok'); });
  await new Promise(function (resolve) { server.listen(0, '127.0.0.1', resolve); });
  var port = server.address().port;

  // OutgoingMessage.setTimeout forwards to the socket now or once the socket arrives.
  var outgoing = new http.OutgoingMessage(), seen = [];
  outgoing.socket = { setTimeout: function (ms) { seen.push('now:' + ms); } };
  outgoing.setTimeout(42);
  var later = new http.OutgoingMessage();
  later.setTimeout(23);
  later.emit('socket', { setTimeout: function (ms) { seen.push('later:' + ms); } });
  out.push(seen);

  // ClientRequest: the option timeout is on the socket at 'socket'; req.setTimeout waits for connect.
  var timeouts = await new Promise(function (resolve) {
    var req = http.get({ port: port, host: '127.0.0.1', timeout: 2000, agent: false }, function (res) { res.resume(); });
    req.setTimeout(1000);
    var seen = [];
    req.on('socket', function (socket) {
      seen.push(socket.timeout);
      socket.on('connect', function () { seen.push(socket.timeout); });
    });
    req.on('close', function () { resolve(seen); });
  });
  out.push(timeouts);

  // setTimeout above 2^31-1 warns and clamps to 1.
  var req2 = http.request({ port: port, host: '127.0.0.1', agent: false }).setTimeout(Math.pow(2, 40));
  req2.on('response', function (res) { res.resume(); }); req2.end();
  await new Promise(function (resolve) { req2.on('close', resolve); });
  out.push(warnings);

  // The agent emits 'free' for a non-keep-alive socket too, and a queued request gets its socket when the first closes.
  var agent = new http.Agent({ maxSockets: 1 }), frees = 0;
  agent.on('free', function () { frees++; });
  var opts = { agent: agent, host: '127.0.0.1', port: port, path: '/' };
  var queued = await new Promise(function (resolve) {
    var r1 = http.get(opts, function (res) { res.resume(); });
    var r2 = http.get(opts, function (res) { res.resume(); res.on('end', function () { setTimeout(function () { resolve([frees >= 1, !!r2.socket]); }, 20); }); });
  });
  out.push(queued);
  server.close();
  return out;
};
