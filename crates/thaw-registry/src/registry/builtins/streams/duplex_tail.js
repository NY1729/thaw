
// Stage 3: Node's Duplex, Transform, PassThrough, pipeline, compose, duplexPair and the Readable operators become the public
// ones (the wiring `lib/stream.js` does in Node). The registry's own classes above stay reachable under hidden symbols for the
// consumers that still use their private fields (net.Socket, Http2ServerRequest).
(function() {
  var NodeDuplex = __streamsRequire('internal/streams/duplex'), NodeTransform = __streamsRequire('internal/streams/transform'),
    NodePassThrough = __streamsRequire('internal/streams/passthrough'), pipelineModule = __streamsRequire('internal/streams/pipeline'),
    composeImpl = __streamsRequire('internal/streams/compose'), eos = __streamsRequire('internal/streams/end-of-stream'),
    operators = __streamsRequire('internal/streams/operators'), utils = __streamsRequire('internal/streams/utils');
  var legacyDuplex = Duplex, legacyTransform = Transform, legacyPassThrough = PassThrough, legacyFinished = finished;
  Object.defineProperty(NodeDuplex, Symbol.for('thaw.legacyDuplex'), { value: legacyDuplex });
  Object.defineProperty(Stream, Symbol.for('thaw.legacyDuplex'), { value: legacyDuplex });
  Object.defineProperty(NodeTransform, Symbol.for('thaw.legacyTransform'), { value: legacyTransform });
  Object.defineProperty(NodePassThrough, Symbol.for('thaw.legacyPassThrough'), { value: legacyPassThrough });
  // Streams still built on the registry's own classes (zlib, http2) count as instances of the public ones.
  var ordinaryHasInstance = Function.prototype[Symbol.hasInstance];
  [[NodeDuplex, legacyDuplex], [NodeTransform, legacyTransform], [NodePassThrough, legacyPassThrough]].forEach(function(pair) {
    Object.defineProperty(pair[0], Symbol.hasInstance, { configurable: true, value: function(value) { return ordinaryHasInstance.call(this, value) || (this === pair[0] && pair[1].prototype.isPrototypeOf(value)); } });
  });
  // toWeb / fromWeb stay the registry's adapters (they work on any stream through its public events).
  NodeDuplex.toWeb = legacyDuplex.toWeb;
  NodeDuplex.fromWeb = legacyDuplex.fromWeb;
  Reflect.ownKeys(operators.streamReturningOperators).forEach(function(key) {
    var op = operators.streamReturningOperators[key];
    function fn() { if (new.target) throw new TypeError('Illegal constructor'); return NodeReadable.from(op.apply(this, arguments)); }
    Object.defineProperty(fn, 'name', { value: op.name });
    Object.defineProperty(fn, 'length', { value: op.length });
    Object.defineProperty(NodeReadable.prototype, key, { value: fn, enumerable: false, configurable: true, writable: true });
  });
  Reflect.ownKeys(operators.promiseReturningOperators).forEach(function(key) {
    var op = operators.promiseReturningOperators[key];
    function fn() { if (new.target) throw new TypeError('Illegal constructor'); return op.apply(this, arguments); }
    Object.defineProperty(fn, 'name', { value: op.name });
    Object.defineProperty(fn, 'length', { value: op.length });
    Object.defineProperty(NodeReadable.prototype, key, { value: fn, enumerable: false, configurable: true, writable: true });
  });
  // Node v22.23.1 has no asIndexedPairs (the registry's own Readable carried one).
  delete NodeReadable.prototype.asIndexedPairs;
  var pipelineImpl = pipelineModule.pipelineImpl;
  function legacyAware(stream) { return stream && typeof stream === 'object' && Array.isArray(stream._destroyWaiters); }
  function finishedAny(stream, options, callback) { return legacyAware(stream) ? legacyFinished.apply(null, arguments) : eos.apply(null, arguments); }
  finishedAny.finished = eos.finished;
  var promises = {
    pipeline: function() {
      var streams = Array.prototype.slice.call(arguments);
      return new Promise(function(resolve, reject) {
        var signal, end, last = streams[streams.length - 1];
        if (last && typeof last === 'object' && !utils.isNodeStream(last) && !utils.isIterable(last) && !utils.isWebStream(last)) { var options = streams.pop(); signal = options.signal; end = options.end; }
        pipelineImpl(streams, function(error, value) { if (error) reject(error); else resolve(value); }, { signal: signal, end: end });
      });
    },
    finished: function(stream, options) {
      return legacyAware(stream) ? new Promise(function(resolve, reject) { legacyFinished(stream, Object.assign({}, options || {}, { cleanup: true }), function(error) { if (error) reject(error); else resolve(); }); }) : eos.finished(stream, options);
    }
  };
  module.exports.Duplex = NodeDuplex;
  module.exports.Transform = NodeTransform;
  module.exports.PassThrough = NodePassThrough;
  module.exports.pipeline = pipelineModule.pipeline;
  module.exports.compose = composeImpl;
  module.exports.finished = finishedAny;
  module.exports.duplexPair = __streamsRequire('internal/streams/duplexpair');
  module.exports.promises = promises;
})();
