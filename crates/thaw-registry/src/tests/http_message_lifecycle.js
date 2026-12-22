var http = require('node:http');
module.exports = async function () {
  var out = [];
  function listen(handler) {
    var server = http.createServer(handler);
    return new Promise(function (resolve) { server.listen(0, '127.0.0.1', function () { resolve(server); }); });
  }
  function thrown(fn) { try { fn(); return 'no throw'; } catch (e) { return e.code + ':' + e.name; } }

  // IncomingMessage is a Readable: destroyed stays false at 'end', closed/destroyed flip at 'close'.
  var server = await listen(function (req, res) { res.end('hello'); });
  var port = server.address().port;
  var states = await new Promise(function (resolve) {
    http.get({ port: port, agent: false }, function (res) {
      var seen = [['start', res.destroyed, res.closed, res.errored], ['readable', typeof res.read, res.readableFlowing]];
      res.on('end', function () { seen.push(['end', res.destroyed, res.closed]); });
      res.on('close', function () { seen.push(['close', res.destroyed, res.closed]); resolve(seen); });
      res.resume();
    });
  });
  out.push(states);

  // res.destroy(err): errored is set synchronously, closed only at 'close'.
  var destroyed = await new Promise(function (resolve) {
    http.get({ port: port, agent: false }, function (res) {
      res.req.on('error', function () {});
      var err = new Error('boom'), seen = [];
      res.on('error', function (e) { seen.push(['error', e === err]); });
      res.on('close', function () { seen.push(['close', res.closed, res.destroyed, res.errored === err]); resolve(seen); });
      res.destroy(err);
      seen.push(['sync', res.destroyed, res.closed, res.errored === err]);
    });
  });
  out.push(destroyed);

  // A detached IncomingMessage has no socket; connection and socket are one property.
  var message = new http.IncomingMessage();
  out.push([message.connection, message.socket]);
  message.connection = 'x';
  out.push([message.socket, message.connection]);

  // req.abort() / req.destroy() inside a response, with and without error listeners.
  var results = [];
  for (var method of ['abort', 'destroy']) {
    results.push(await new Promise(function (resolve) {
      var seen = [];
      var req = http.get({ port: port, agent: false }, function (res) {
        res.on('close', function () { seen.push('res close'); });
        res.on('data', function () { req[method](); seen.push([method, req.aborted, req.destroyed]); });
      });
      req.on('error', function (e) { seen.push('req error ' + e.code); });
      req.on('close', function () { seen.push('req close'); setTimeout(function () { resolve(seen); }, 20); });
    }));
  }
  out.push(results);

  // AbortSignal destroys the request with an AbortError (before and after it is sent).
  var signals = [];
  for (var early of [false, true]) {
    signals.push(await new Promise(function (resolve) {
      var controller = new AbortController();
      if (early) controller.abort();
      var req = http.get({ port: port, agent: false, signal: controller.signal }, function () { signals.push('response'); });
      var seen = [['sync', req.destroyed, req.aborted]];
      req.on('error', function (e) { seen.push([e.code, e.name]); });
      req.on('close', function () { seen.push('close'); resolve(seen); });
      if (!early) controller.abort();
    }));
  }
  out.push(signals);

  // A keep-alive response frees its socket: req.destroyed is true at 'end', and destroy() leaves the socket alone.
  var agent = new http.Agent({ keepAlive: true });
  var free = await new Promise(function (resolve) {
    var seen = [];
    var req = http.request({ port: port, agent: agent }, function (res) {
      seen.push(['response', req.destroyed]);
      res.on('end', function () {
        seen.push(['end', req.destroyed]);
        req.destroy();
        seen.push(['after destroy', req.socket.destroyed]);
      });
      res.on('close', function () { seen.push(['res close', req.destroyed]); resolve(seen); });
      res.resume();
    });
    req.on('socket', function (socket) { socket.on('free', function () { seen.push('free'); }); });
    req.end();
  });
  agent.destroy();
  out.push(free);

  // A request queued behind maxSockets is visible in agent.requests before end() and stays until a socket frees.
  var slow = await listen(function (req, res) { res.writeHead(200); res.write('a'); setTimeout(function () { res.end(); }, 30); });
  var limited = new http.Agent({ maxSockets: 1 });
  var queue = await new Promise(function (resolve) {
    var seen = [];
    var first = http.request({ port: slow.address().port, agent: limited }, function (res) {
      var second = http.request({ port: slow.address().port, agent: limited, path: '/queued' });
      seen.push([Object.keys(limited.sockets).length, Object.keys(limited.requests).length]);
      second.on('error', function () {});
      second.end();
      second.abort();
      seen.push([Object.keys(limited.sockets).length, Object.keys(limited.requests).length, second.destroyed, second.aborted]);
      res.on('end', function () { setTimeout(function () { seen.push([Object.keys(limited.sockets).length, Object.keys(limited.requests).length]); resolve(seen); }, 50); });
      res.resume();
    });
    first.end();
  });
  out.push(queue);
  slow.close();

  // OutgoingMessage state: not closed, writable, writableFinished only after 'finish'.
  var outgoing = new http.OutgoingMessage();
  out.push([outgoing.destroyed, outgoing.closed, outgoing.writable, outgoing.errored, outgoing.writableCorked, outgoing.writableEnded, outgoing.writableFinished]);
  out.push([thrown(function () { outgoing.write(''); }), thrown(function () { outgoing.setHeader(); }), thrown(function () { outgoing.setHeader(404); }), thrown(function () { outgoing.write.call({ _header: 'x', _hasBody: 'y' }, null); }), thrown(function () { outgoing.write.call({ _header: 'x', _hasBody: 'y' }, 1); }), thrown(function () { outgoing.addTrailers({ 404: 'あ' }); }), thrown(function () { outgoing.addTrailers(); })]);
  outgoing.destroy();
  out.push([outgoing.destroyed, typeof http.ClientRequest.prototype._implicitHeader, typeof http.ServerResponse.prototype._implicitHeader]);

  // ServerResponse: finish before close, closed only at 'close', writable stays true.
  var serverSeen = [];
  var gate = await listen(function (req, res) {
    serverSeen.push(['start', res.destroyed, res.closed, res.writable, res.writableFinished]);
    res.on('finish', function () { serverSeen.push(['finish', res.writableFinished, res.closed]); });
    res.on('close', function () { serverSeen.push(['close', res.closed, res.writable, res.destroyed]); });
    res.end('x');
  });
  await new Promise(function (resolve) { http.get({ port: gate.address().port, agent: false }, function (res) { res.resume(); res.on('end', resolve); }); });
  await new Promise(function (resolve) { setTimeout(resolve, 30); });
  out.push(serverSeen);
  gate.close();
  server.close();
  return out;
};
