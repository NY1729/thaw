
// Stage 3: Node's Duplex, Transform, PassThrough, pipeline, compose, duplexPair and the Readable operators become the public
// ones (the wiring `lib/stream.js` does in Node).
(function() {
  var NodeDuplex = __streamsRequire('internal/streams/duplex'), NodeTransform = __streamsRequire('internal/streams/transform'),
    NodePassThrough = __streamsRequire('internal/streams/passthrough'), pipelineModule = __streamsRequire('internal/streams/pipeline'),
    composeImpl = __streamsRequire('internal/streams/compose'), eos = __streamsRequire('internal/streams/end-of-stream'),
    operators = __streamsRequire('internal/streams/operators'), utils = __streamsRequire('internal/streams/utils');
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
      return eos.finished(stream, options);
    }
  };
  module.exports.Duplex = NodeDuplex;
  module.exports.Transform = NodeTransform;
  module.exports.PassThrough = NodePassThrough;
  module.exports.pipeline = pipelineModule.pipeline;
  module.exports.compose = composeImpl;
  module.exports.finished = eos;
  module.exports.duplexPair = __streamsRequire('internal/streams/duplexpair');
  module.exports.promises = promises;
})();
