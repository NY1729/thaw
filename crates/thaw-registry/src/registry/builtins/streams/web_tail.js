
// Stage 3b: Node's Readable/Writable/Duplex <-> WHATWG stream adapters (`lib/internal/webstreams/adapters.js`), written against the
// realm's own ReadableStream / WritableStream and Node's ported classes. Byte chunks cross as Uint8Array like in Node.
(function() {
  var NodeReadable = __streamsRequire('internal/streams/readable'), NodeWritable = __streamsRequire('internal/streams/writable'),
    NodeDuplex = __streamsRequire('internal/streams/duplex'), utils = __streamsRequire('internal/streams/utils'),
    eos = __streamsRequire('internal/streams/end-of-stream'), destroyImpl = __streamsRequire('internal/streams/destroy'),
    errors = __streamsRequire('internal/errors'), codes = errors.codes, AbortError = errors.AbortError,
    addAbortSignalNoValidate = __streamsRequire('internal/streams/add-abort-signal').addAbortSignalNoValidate;
  function noop() {}
  // The realm's web streams keep their controller in `_controller`; Node's addAbortSignal reaches it through this symbol.
  var controllerErrorKey = Symbol.for('nodejs.webstream.controllerErrorFunction');
  [globalThis.ReadableStream, globalThis.WritableStream].forEach(function(Ctor) {
    if (typeof Ctor !== 'function' || Object.prototype.hasOwnProperty.call(Ctor.prototype, controllerErrorKey)) return;
    Object.defineProperty(Ctor.prototype, controllerErrorKey, { configurable: true, get: function() { var stream = this; return function(error) { stream._controller.error(error); }; } });
    // end-of-stream waits on this deferred; it settles when the stream leaves its open state (observed through `_state`).
    Object.defineProperty(Ctor.prototype, Symbol.for('nodejs.webstream.isClosedPromise'), { configurable: true, get: function() {
      var stream = this, closed = { promise: null }, state = stream._state;
      closed.promise = new Promise(function(resolve, reject) { closed.resolve = resolve; closed.reject = reject; });
      function settle() { if (stream._state === 'errored') closed.reject(stream._error); else closed.resolve(); }
      if (state === 'closed' || state === 'errored') settle();
      else Object.defineProperty(stream, '_state', { configurable: true, enumerable: true, get: function() { return state; }, set: function(value) { state = value; if (value === 'closed' || value === 'errored') Promise.resolve().then(settle); } });
      Object.defineProperty(stream, Symbol.for('nodejs.webstream.isClosedPromise'), { value: closed });
      closed.promise.catch(noop);
      return closed;
    } });
  });
  function invalidArg(name, type, value) { return codes.ERR_INVALID_ARG_TYPE(name, type, value); }
  function prematureToAbort(error) { return error && error.code === 'ERR_STREAM_PREMATURE_CLOSE' ? new AbortError(undefined, { cause: error }) : error; }
  function destroyStream(stream, reason) { if (stream && typeof stream.destroy === 'function') stream.destroy(reason); }
  function strategyFor(options, objectMode, highWaterMark) {
    if (options && options.strategy != null) return options.strategy;
    return objectMode ? new globalThis.CountQueuingStrategy({ highWaterMark: highWaterMark }) : { highWaterMark: highWaterMark, size: function(chunk) { return chunk && chunk.byteLength !== undefined ? chunk.byteLength : 1; } };
  }

  NodeReadable.toWeb = function(streamReadable, options) {
    if (!utils.isReadableNodeStream(streamReadable)) throw invalidArg('streamReadable', 'stream.Readable', streamReadable);
    if (streamReadable.destroyed || !utils.isReadable(streamReadable)) { var already = new globalThis.ReadableStream(); already.cancel(); return already; }
    var objectMode = streamReadable.readableObjectMode, highWaterMark = streamReadable.readableHighWaterMark, controller, canceled = false;
    function onData(chunk) {
      if (!objectMode && globalThis.Buffer.isBuffer(chunk)) chunk = new Uint8Array(chunk);
      controller.enqueue(chunk);
      if (controller.desiredSize <= 0) streamReadable.pause();
    }
    streamReadable.pause();
    var cleanup = eos(streamReadable, function(error) {
      error = prematureToAbort(error);
      cleanup();
      streamReadable.on('error', noop);
      if (error) { if (!canceled) controller.error(error); return; }
      if (canceled) return;
      controller.close();
    });
    streamReadable.on('data', onData);
    return new globalThis.ReadableStream({
      start: function(c) { controller = c; },
      pull: function() { streamReadable.resume(); },
      cancel: function(reason) { canceled = true; destroyStream(streamReadable, reason); }
    }, strategyFor(options, objectMode, highWaterMark));
  };

  NodeReadable.fromWeb = function(readableStream, options) {
    if (!utils.isReadableStream(readableStream)) throw invalidArg('readableStream', 'ReadableStream', readableStream);
    options = options || {};
    var reader = readableStream.getReader(), closed = false;
    var readable = new NodeReadable({
      objectMode: options.objectMode, highWaterMark: options.highWaterMark, encoding: options.encoding, signal: options.signal,
      read: function() {
        reader.read().then(function(chunk) { if (chunk.done) readable.push(null); else readable.push(chunk.value); }, function(error) { destroyStream(readable, error); });
      },
      destroy: function(error, callback) {
        function done() { try { callback(error); } catch (thrown) { process.nextTick(function() { throw thrown; }); } }
        if (!closed) { reader.cancel(error).then(done, done); return; }
        done();
      }
    });
    reader.closed.then(function() { closed = true; }, function(error) { closed = true; destroyStream(readable, error); });
    return readable;
  };

  NodeWritable.toWeb = function(streamWritable, options) {
    if (!utils.isWritableNodeStream(streamWritable)) throw invalidArg('streamWritable', 'stream.Writable', streamWritable);
    if (streamWritable.destroyed || !utils.isWritable(streamWritable)) { var already = new globalThis.WritableStream(); already.close(); return already; }
    var highWaterMark = streamWritable.writableHighWaterMark, objectMode = streamWritable.writableObjectMode, controller, backpressure, closed;
    function settleBackpressure(error) { if (backpressure !== undefined) { var current = backpressure; backpressure = undefined; if (error) current.reject(error); else current.resolve(); } }
    streamWritable.on('drain', function() { settleBackpressure(); });
    var cleanup = eos(streamWritable, { readable: false }, function(error) {
      error = prematureToAbort(error);
      cleanup();
      streamWritable.on('error', noop);
      if (error) { settleBackpressure(error); if (controller !== undefined) controller.error(error); if (closed !== undefined) closed.reject(error); return; }
      if (closed !== undefined) closed.resolve();
    });
    return new globalThis.WritableStream({
      start: function(c) { controller = c; },
      write: function(chunk) {
        if (streamWritable.writableNeedDrain || !streamWritable.write(chunk)) {
          var resolvers = {}; resolvers.promise = new Promise(function(resolve, reject) { resolvers.resolve = resolve; resolvers.reject = reject; });
          backpressure = resolvers;
          return resolvers.promise;
        }
      },
      abort: function(reason) { destroyStream(streamWritable, reason); },
      close: function() {
        if (closed === undefined && !streamWritable.writableEnded) {
          closed = {}; closed.promise = new Promise(function(resolve, reject) { closed.resolve = resolve; closed.reject = reject; });
          streamWritable.end();
          return closed.promise;
        }
        controller = undefined;
        return Promise.resolve();
      }
    }, strategyFor(options, objectMode, highWaterMark));
  };

  NodeWritable.fromWeb = function(writableStream, options) {
    if (!utils.isWritableStream(writableStream)) throw invalidArg('writableStream', 'WritableStream', writableStream);
    options = options || {};
    var writer = writableStream.getWriter(), closed = false;
    var writable = new NodeWritable({
      objectMode: options.objectMode, highWaterMark: options.highWaterMark, decodeStrings: options.decodeStrings, signal: options.signal,
      write: function(chunk, encoding, callback) { writer.ready.then(function() { return writer.write(chunk); }).then(function() { callback(); }, callback); },
      final: function(callback) { writer.ready.then(function() { return writer.close(); }).then(function() { closed = true; callback(); }, callback); },
      destroy: function(error, callback) {
        function done() { try { callback(error); } catch (thrown) { process.nextTick(function() { throw thrown; }); } }
        if (!closed) { writer.abort(error).then(done, done); return; }
        done();
      }
    });
    writer.closed.then(function() { closed = true; }, function(error) { closed = true; destroyStream(writable, error); });
    return writable;
  };

  NodeDuplex.toWeb = function(duplex) {
    if (!utils.isDuplexNodeStream(duplex)) throw invalidArg('streamDuplex', 'stream.Duplex', duplex);
    return { readable: NodeReadable.toWeb(duplex), writable: NodeWritable.toWeb(duplex) };
  };

  NodeDuplex.fromWeb = function(pair, options) {
    if (pair === null || typeof pair !== 'object') throw invalidArg('pair', 'Object', pair);
    if (!utils.isReadableStream(pair.readable)) throw invalidArg('pair.readable', 'ReadableStream', pair.readable);
    if (!utils.isWritableStream(pair.writable)) throw invalidArg('pair.writable', 'WritableStream', pair.writable);
    options = options || {};
    var reader = pair.readable.getReader(), writer = pair.writable.getWriter(), readableClosed = false, writableClosed = false;
    var duplex = new NodeDuplex({
      allowHalfOpen: options.allowHalfOpen, decodeStrings: options.decodeStrings, objectMode: options.objectMode, highWaterMark: options.highWaterMark,
      readableObjectMode: options.readableObjectMode, writableObjectMode: options.writableObjectMode, encoding: options.encoding, signal: options.signal,
      read: function() { reader.read().then(function(chunk) { if (chunk.done) duplex.push(null); else duplex.push(chunk.value); }, function(error) { destroyStream(duplex, error); }); },
      write: function(chunk, encoding, callback) { writer.ready.then(function() { return writer.write(chunk); }).then(function() { callback(); }, callback); },
      final: function(callback) { writer.ready.then(function() { return writer.close(); }).then(function() { writableClosed = true; callback(); }, callback); },
      destroy: function(error, callback) {
        function done() { try { callback(error); } catch (thrown) { process.nextTick(function() { throw thrown; }); } }
        var pending = [];
        if (!readableClosed) pending.push(reader.cancel(error));
        if (!writableClosed) pending.push(writer.abort(error));
        if (pending.length) Promise.all(pending).then(done, done); else done();
      }
    });
    reader.closed.then(function() { readableClosed = true; }, function(error) { readableClosed = true; destroyStream(duplex, error); });
    writer.closed.then(function() { writableClosed = true; }, function(error) { writableClosed = true; destroyStream(duplex, error); });
    return duplex;
  };
})();
