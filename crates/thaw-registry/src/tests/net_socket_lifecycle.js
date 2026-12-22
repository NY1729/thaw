var net = require('node:net');
module.exports = async function () {
  var out = [];
  function listen(handler, options) {
    var server = net.createServer(options || {}, handler);
    return new Promise(function (resolve) { server.listen(0, '127.0.0.1', function () { resolve(server); }); });
  }
  function closed(socket) { return new Promise(function (resolve) { socket.on('close', resolve); }); }

  // A default socket does not allow half-open: 'end' leaves it writable, then it ends itself, finishes and closes.
  var server = await listen(function (peer) { peer.end('bye'); });
  var client = net.connect(server.address().port, '127.0.0.1'), events = [], data = [];
  out.push([client.allowHalfOpen, client.listenerCount('end'), client.connecting]);
  client.on('data', function (chunk) { data.push(chunk.toString()); });
  client.on('end', function () { events.push('end:' + client.writable + ':' + client.destroyed); });
  client.on('finish', function () { events.push('finish:' + client.destroyed); });
  client.on('close', function (hadError) { events.push('close:' + hadError + ':' + client.destroyed); });
  await closed(client);
  out.push([data, events]);
  server.close();

  // A write after the peer ended the connection fails with EPIPE on the next tick.
  server = await listen(function (peer) { peer.end(); });
  client = net.connect(server.address().port, '127.0.0.1');
  events = [];
  var failure = new Promise(function (resolve) {
    client.on('error', function (error) { events.push('error:' + error.code + ':' + error.message); resolve(); });
  });
  client.on('end', function () {
    var returned = client.write('late', function (error) { events.push('callback:' + (error && error.code)); });
    events.push('write:' + returned + ':' + events.length);
  });
  client.resume();
  client.end();
  var ended = closed(client);
  await failure;
  await ended;
  out.push(events);
  server.close();

  // allowHalfOpen keeps the write side open after 'end' until the user ends it.
  server = await listen(function (peer) { peer.on('data', function () {}); peer.on('end', function () { peer.end('done'); }); peer.on('error', function () {}); }, { allowHalfOpen: true });
  client = net.connect({ port: server.address().port, host: '127.0.0.1', allowHalfOpen: true });
  events = [];
  var received = [];
  client.on('data', function (chunk) { received.push(chunk.toString()); });
  client.on('end', function () { events.push('end:' + client.writable + ':' + client.destroyed + ':' + client.allowHalfOpen); });
  client.on('finish', function () { events.push('finish'); });
  var done = closed(client);
  client.write('hello');
  setTimeout(function () { client.end(); }, 20);
  await done;
  events.push('closed:' + client.destroyed);
  out.push([received, events]);
  server.close();

  // A write queued before the connection is up fails when the socket is destroyed first.
  server = await listen(function () {});
  client = net.connect({ port: server.address().port, host: '127.0.0.1' });
  events = [];
  client.on('connect', function () { events.push('connect'); });
  client.write('foo', function (error) { events.push('write:' + error.code); });
  var gone = closed(client);
  client.destroy();
  await gone;
  out.push(events);

  // destroy(error) emits 'error' before 'close(true)'; reconnecting afterwards starts counting bytes again.
  client = net.connect({ port: server.address().port, host: '127.0.0.1' });
  events = [];
  client.on('error', function (error) { events.push('error:' + error.message); });
  client.on('close', function (hadError) { events.push('close:' + hadError); });
  await new Promise(function (resolve) { client.on('connect', resolve); });
  client.write('abc');
  client.destroy(new Error('boom'));
  events.push('destroyed:' + client.destroyed);
  await new Promise(function (resolve) { client.once('close', resolve); });
  var afterDestroy = events.slice(), before = client.bytesWritten;
  client.connect({ port: server.address().port, host: '127.0.0.1' });
  await new Promise(function (resolve) { client.once('connect', resolve); });
  out.push([afterDestroy, before, client.bytesWritten, client.destroyed]);
  client.destroy();
  await closed(client);
  server.close();
  return out;
};
