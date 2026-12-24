pub(super) fn source(name: &str) -> Option<&'static str> {
    match name {
        "http" => Some(
            r#"var net = require('node:net'), EventEmitter = require('node:events'), Readable = require('node:stream').Readable;
             function IncomingMessage(socket) { Readable.call(this, socket ? { highWaterMark: socket.readableHighWaterMark } : undefined); this._readableState.readingMore = true; this.socket = socket; this.statusCode = null; this.statusMessage = null; this.headers = {}; this.headersDistinct = {}; this.rawHeaders = []; this.trailers = {}; this.rawTrailers = []; this.complete = false; this.aborted = false; this.method = null; this.url = ''; this.httpVersion = '1.1'; this.httpVersionMajor = 1; this.httpVersionMinor = 1; this._consuming = false; this._dumped = false; }
             Object.setPrototypeOf(IncomingMessage.prototype, Readable.prototype); Object.setPrototypeOf(IncomingMessage, Readable); Object.defineProperty(IncomingMessage.prototype, 'connection', { configurable: true, get: function() { return this.socket; }, set: function(value) { this.socket = value; } });
             IncomingMessage.prototype._read = function() { if (!this._consuming) { this._readableState.readingMore = false; this._consuming = true; } this._resumeBodyParser(); this._readableState.reading = false; };
             IncomingMessage.prototype._destroy = function(error, callback) { var message = this, thrown, hasThrown = false; if (!this.readableEnded || !this.complete) { this.aborted = true; try { this.emit('aborted'); } catch (reason) { thrown = reason; hasThrown = true; } } if (this.aborted) { this._bodyResume = null; if (this._bodyReadGate) this._bodyReadGate(); } if (this.socket && !this.socket.destroyed && this.aborted) this.socket.destroy(error); process.nextTick(function() { callback(message.listenerCount('error') === 0 ? null : error); }); if (hasThrown) throw thrown; };
             IncomingMessage.prototype.emit = function(name) { var result = Readable.prototype.emit.apply(this, arguments); if (name === 'end') this._resumeBodyParser(); return result; };
             IncomingMessage.prototype._resumeBodyParser = function() { if (this._bodyReadGate) this._bodyReadGate(); var message = this, resume = this._bodyResume; if (resume) queueMicrotask(function() { if (message._bodyResume === resume) resume(); }); };
             IncomingMessage.prototype._dump = function() { if (!this._dumped) { this._dumped = true; this.removeAllListeners('data'); this.resume(); } };
             IncomingMessage.prototype.setTimeout = function(milliseconds, callback) { if (callback) this.on('timeout', callback); this.socket.setTimeout(milliseconds); return this; };
             var discardDuplicateFields = { 'content-type': 1, 'content-length': 1, 'user-agent': 1, 'referer': 1, 'host': 1, 'authorization': 1, 'proxy-authorization': 1, 'if-modified-since': 1, 'if-unmodified-since': 1, 'from': 1, 'location': 1, 'max-forwards': 1, 'retry-after': 1, 'etag': 1, 'last-modified': 1, 'server': 1, 'age': 1, 'expires': 1 };
             IncomingMessage.prototype._addHeaderLine = function(field, value, dest) { field = String(field).toLowerCase(); if (field === 'set-cookie') { if (dest[field] !== undefined) dest[field].push(value); else dest[field] = [value]; } else if (field === 'cookie') { if (typeof dest[field] === 'string') dest[field] += '; ' + value; else dest[field] = value; } else if (discardDuplicateFields[field] === 1) { if (dest[field] === undefined) dest[field] = value; } else if (this.joinDuplicateHeaders && dest[field] !== undefined) { dest[field] += ', ' + value; } else if (typeof dest[field] === 'string') { dest[field] += ', ' + value; } else { dest[field] = value; } };
             IncomingMessage.prototype._addHeaderLineDistinct = function(field, value, dest) { field = String(field).toLowerCase(); if (!dest[field]) dest[field] = [value]; else dest[field].push(value); };
             IncomingMessage.prototype._addHeaderLines = function(headers, n) { if (headers && headers.length) { var dest; if (this.complete) { this.rawTrailers = headers; dest = this.trailers; } else { this.rawHeaders = headers; dest = this.headers; } if (dest) for (var i = 0; i < n; i += 2) this._addHeaderLine(headers[i], headers[i + 1], dest); } };
             IncomingMessage.prototype._abortBody = function() { if (!this.destroyed && !this.readableEnded) this.destroy(Object.assign(new Error('aborted'), { code: 'ECONNRESET' })); };
             Object.defineProperty(IncomingMessage.prototype, '_bodyBytes', { configurable: true, get: function() { return this.readableLength; } }); IncomingMessage.prototype._decoderTail = ''; IncomingMessage.prototype._blockedPipes = function() { return false; };
             IncomingMessage.prototype._syncReadGate = function() { if (this._bodyReadGate) this._bodyReadGate(); };
             IncomingMessage.prototype._queueBody = function(body) { if (!body.length || this.destroyed) return 0; var count = Math.min(body.length, 16384 - this.readableLength); if (count <= 0) { this._syncReadGate(); return 0; } this.push(Buffer.from(body.subarray(0, count))); this._syncReadGate(); return count; };
             IncomingMessage.prototype._finishBody = function() { if (this.destroyed || this._readableState.ended) return; this.push(null); if (this._bodyReadGate) this._bodyReadGate(); };
             function codedError(Type, code, message) { var error = new Type(message); error.code = code; return error; }
             function receivedText(value) { if (value === undefined || value === null) return ' Received ' + value; if (typeof value === 'function') return ' Received function ' + value.name; if (typeof value === 'object') return value.constructor && value.constructor.name ? ' Received an instance of ' + value.constructor.name : ' Received ' + Object.prototype.toString.call(value); var shown = typeof value === 'string' ? "'" + value + "'" : String(value); if (shown.length > 28) shown = shown.slice(0, 25) + '...'; return ' Received type ' + typeof value + ' (' + shown + ')'; }
             function argTypeError(name, expected, value) { return codedError(TypeError, 'ERR_INVALID_ARG_TYPE', 'The "' + name + '" ' + (name.indexOf('.') >= 0 ? 'property' : 'argument') + ' must be ' + expected + '.' + receivedText(value)); }
             function checkRequestOptions(result) { if (result.host != null && typeof result.host !== 'string') throw argTypeError('options.host', 'of type string or one of undefined or null', result.host); if (result.hostname != null && typeof result.hostname !== 'string') throw argTypeError('options.hostname', 'of type string or one of undefined or null', result.hostname); if (result.method != null && typeof result.method !== 'string') throw argTypeError('options.method', 'of type string', result.method); if (result.method != null) validateHeaderName(result.method, 'Method'); if (result.insecureHTTPParser !== undefined && typeof result.insecureHTTPParser !== 'boolean') throw argTypeError('options.insecureHTTPParser', 'of type boolean', result.insecureHTTPParser);if (result.path != null && /[^!-ÿ]/.test(String(result.path))) throw codedError(TypeError, 'ERR_UNESCAPED_CHARACTERS', 'Request path contains unescaped characters'); if (result.headers && !Array.isArray(result.headers) && result.headers.host !== undefined && typeof result.headers.host !== 'string') throw argTypeError('options.headers.host', 'of type string', result.headers.host); if (result.timeout !== undefined && typeof result.timeout !== 'number') throw argTypeError('timeout', 'of type number', result.timeout); }
             function normalizeOptions(input, options) { var result = {}; if (typeof input === 'string' || input instanceof URL) { var url = input instanceof URL ? input : new URL(String(input)); result.protocol = url.protocol; result.hostname = url.hostname; if (url.port) result.port = Number(url.port); result.path = url.pathname + url.search; result.auth = url.username ? decodeURIComponent(url.username) + ':' + decodeURIComponent(url.password) : undefined; if (input instanceof URL) Object.assign(result, input); } else if (input) Object.assign(result, input); if (options) Object.assign(result, options); var expectedProtocol = result._defaultProtocol || 'http:'; result.protocol = result.protocol || expectedProtocol; if (result.protocol !== expectedProtocol) throw codedError(TypeError, 'ERR_INVALID_PROTOCOL', 'Protocol "' + result.protocol + '" not supported. Expected "' + expectedProtocol + '"'); checkRequestOptions(result); result.hostname = result.hostname || result.host || 'localhost'; result.port = result.port ? Number(result.port) : undefined;result.path = result.path || '/'; result.method = String(result.method || 'GET').toUpperCase(); return result; }
             function OutgoingMessage() { EventEmitter.call(this); this._closed = false; this._wf = false; this._errored = undefined; this.outputData = []; this.outputSize = 0; this.writable = true; this.destroyed = false; this._last = false; this.chunkedEncoding = false; this.shouldKeepAlive = true; this.maxRequestsOnConnectionReached = false; this._defaultKeepAlive = true; this.useChunkedEncodingByDefault = true; this.sendDate = false; this._removedConnection = false; this._removedContLen = false; this._removedTE = false; this.strictContentLength = false; this._contentLength = null; this._hasBody = true; this._trailer = ''; this.finished = false; this._headerSent = false; this.socket = null; this.headersSent = false; this._hdrMap = Object.create(null); this._hdrNames = Object.create(null); }
             OutgoingMessage.prototype = Object.create(EventEmitter.prototype); OutgoingMessage.prototype.constructor = OutgoingMessage;
             OutgoingMessage.prototype.setHeader = function(name, value) { if (this._header) throw codedError(Error, 'ERR_HTTP_HEADERS_SENT', 'Cannot set headers after they are sent to the client'); return ClientRequest.prototype.setHeader.call(this, name, value); }; OutgoingMessage.prototype.getHeader = function(name) { return ClientRequest.prototype.getHeader.call(this, name); }; OutgoingMessage.prototype.getHeaders = function() { return ClientRequest.prototype.getHeaders.call(this); }; OutgoingMessage.prototype.getHeaderNames = function() { return ClientRequest.prototype.getHeaderNames.call(this); }; OutgoingMessage.prototype.hasHeader = function(name) { return ClientRequest.prototype.hasHeader.call(this, name); }; OutgoingMessage.prototype.removeHeader = function(name) { return ClientRequest.prototype.removeHeader.call(this, name); };
             OutgoingMessage.prototype.getRawHeaderNames = function() { var names = this._hdrNames; return Object.keys(this._hdrMap).map(function(key) { return names[key]; }); }; OutgoingMessage.prototype.appendHeader = function(name, value) { if (!this.hasHeader(name)) return this.setHeader(name, value); var current = this.getHeader(name); this.setHeader(name, [].concat(current, value)); return this; }; OutgoingMessage.prototype.setHeaders = function(headers) { if (headers && typeof headers.forEach === 'function' && typeof headers.keys === 'function') headers.forEach(function(value, key) { this.setHeader(key, value); }, this); else for (var key of Object.keys(headers || {})) this.setHeader(key, headers[key]); return this; };
             OutgoingMessage.prototype.addTrailers = function(trailers) { this._trailer = ''; for (var key of Object.keys(trailers)) { validateHeaderName(key, 'Trailer name'); if (/[^\t\x20-\x7e\x80-\xff]/.test([].concat(trailers[key]).join(''))) throw codedError(TypeError, 'ERR_INVALID_CHAR', 'Invalid character in trailer content ["' + key + '"]'); this._trailer += key + ': ' + trailers[key] + '\r\n'; } }; OutgoingMessage.prototype.cork = function() { this._corked = (this._corked || 0) + 1; }; OutgoingMessage.prototype.uncork = function() { if (this._corked) this._corked--; }; OutgoingMessage.prototype.setTimeout = function(milliseconds, callback) { if (typeof callback === 'function') this.on('timeout', callback); if (this.socket) this.socket.setTimeout(milliseconds); else this.once('socket', function(socket) { socket.setTimeout(milliseconds); }); return this; }; OutgoingMessage.prototype.flushHeaders = function() { this._headerSent = true; }; OutgoingMessage.prototype.pipe = function() { this.emit('error', new Error('Cannot pipe, not readable')); };
             OutgoingMessage.prototype._implicitHeader = function() { throw codedError(Error, 'ERR_METHOD_NOT_IMPLEMENTED', 'The _implicitHeader() method is not implemented'); };
             OutgoingMessage.prototype.write = function(chunk) { if (chunk === null) throw codedError(TypeError, 'ERR_STREAM_NULL_VALUES', 'May not write null values to stream'); if (!this._header) this._implicitHeader(); if (typeof chunk !== 'string' && !Buffer.isBuffer(chunk) && !ArrayBuffer.isView(chunk)) throw argTypeError('chunk', 'of type string or an instance of Buffer or Uint8Array', chunk); return true; }; OutgoingMessage.prototype.end = function() { this.finished = true; return this; };
             OutgoingMessage.prototype.emit = function(name) { if (name === 'finish') this._wf = true; else if (name === 'close') this._closed = true; return EventEmitter.prototype.emit.apply(this, arguments); };
             OutgoingMessage.prototype.destroy = function(error) { if (this.destroyed) return this; this.destroyed = true; this._errored = error; var message = this; if (this.socket && typeof this.socket.destroy === 'function') this.socket.destroy(error); process.nextTick(function() { if (error) message.emit('error', error); if (!message._closed) message.emit('close'); }); return this; };
             (function(defs) { Object.keys(defs).forEach(function(key) { Object.defineProperty(OutgoingMessage.prototype, key, { get: defs[key], set: function(value) { Object.defineProperty(this, key, { value: value, writable: true, enumerable: true, configurable: true }); }, configurable: true }); }); })({ writableFinished: function() { return this._wf === true; }, writableEnded: function() { return Boolean(this.finished); }, writableCorked: function() { return this._corked || 0; }, writableHighWaterMark: function() { return 16384; }, writableLength: function() { return 0; }, writableNeedDrain: function() { return false; }, writableObjectMode: function() { return false; }, closed: function() { return this._closed === true; }, errored: function() { return this._errored === undefined && !this.destroyed ? null : this._errored; } }); Object.defineProperty(OutgoingMessage.prototype, 'connection', { get: function() { return this.socket; }, set: function(value) { this.socket = value; }, configurable: true });
             function ClientRequest(input, options, callback) { if (!(this instanceof ClientRequest)) return new ClientRequest(input, options, callback); OutgoingMessage.call(this); if (typeof options === 'function') { callback = options; options = undefined; } if (typeof options === 'function') { callback = options; options = undefined; } else if (options !== undefined && options !== null && typeof options !== 'object') throw argTypeError('listener', 'of type function', options); else if (typeof input === 'function') throw argTypeError('input', 'of type string or an instance of URL', input); this._options = normalizeOptions(input, options); var agentOption = options && options.agent !== undefined ? options.agent : (input && typeof input === 'object' ? input.agent : undefined); /* ponytail: a TS subclass overriding Agent methods crosses the AOT/JS boundary as a plain object holding at most compiler-private fields (so a literal {} is accepted too); it gets a one-shot agent until the compiler passes the instance itself */ var copied = Boolean(agentOption) && typeof agentOption === 'object' && Object.getPrototypeOf(agentOption) === Object.prototype && Object.keys(agentOption).every(function(key) { return key.indexOf('__thaw_') === 0; }); if (!copied && agentOption !== undefined && agentOption !== null && agentOption !== false && typeof agentOption.addRequest !== 'function') throw argTypeError('options.agent', 'one of Agent-like Object, undefined, or false', agentOption); this.method = this._options.method; this.path = this._options.path; this.host = this._options.hostname; this.protocol = this._options.protocol; var defaultAgent = this._options._globalAgent || module.exports.globalAgent; this.agent = copied || this._options.agent === false ? new defaultAgent.constructor() : (this._options.agent || (typeof this._options.createConnection === 'function' ? undefined : defaultAgent)); this.shouldKeepAlive = Boolean(this.agent && (this.agent.keepAlive || Number.isFinite(this.agent.maxSockets))); Object.defineProperty(this, 'res', { value: null, writable: true, configurable: true }); var portDefault = Number(this._options.defaultPort || (this.agent && this.agent.defaultPort) || (this.protocol === 'https:' ? 443 : 80)); if (this._options.port === undefined) this._options.port = portDefault;this.socket = this.connection = null; this.aborted = false; this.destroyed = false; this.finished = false; if (this._options.timeout !== undefined) this.timeout = Number(this._options.timeout); this.writableEnded = false; this.headersSent = false; this._hdrMap = Object.create(null); this._hdrNames = Object.create(null); this._chunks = []; this._closeQueued = false; this._terminalErrorSent = false; this._explicitlyDestroyed = false; this._destroyError = undefined; this._destroyedSocket = null; var optionHeaders = this._options.headers; if (optionHeaders && !Array.isArray(optionHeaders) && typeof optionHeaders === 'object') { var headerKeys = Object.keys(optionHeaders); if (headerKeys.length && headerKeys.every(function(key, position) { return key === String(position); })) optionHeaders = headerKeys.map(function(key) { return optionHeaders[key]; }); } if (Array.isArray(optionHeaders)) { var flatHeaders = !Array.isArray(optionHeaders[0]); for (var headerIndex = 0; headerIndex < optionHeaders.length; headerIndex += flatHeaders ? 2 : 1) { var headerName = flatHeaders ? optionHeaders[headerIndex] : optionHeaders[headerIndex][0], headerValue = flatHeaders ? optionHeaders[headerIndex + 1] : optionHeaders[headerIndex][1], headerKey = String(headerName).toLowerCase(); this.setHeader(headerName, this._hdrMap[headerKey] === undefined ? headerValue : [].concat(this._hdrMap[headerKey], headerValue)); } } else if (optionHeaders) for (var name of Object.keys(optionHeaders)) this.setHeader(name, optionHeaders[name]); if (!Array.isArray(optionHeaders) && this._options.setHost !== false && !this.hasHeader('host')) this.setHeader('Host', this.host + (this._options.port === portDefault ? '' : ':' + this._options.port)); if (!Array.isArray(optionHeaders) && this._options.auth && !this.hasHeader('authorization')) this.setHeader('Authorization', 'Basic ' + Buffer.from(this._options.auth).toString('base64')); if (callback !== undefined && callback !== null) { if (typeof callback !== 'function') throw argTypeError('listener', 'of type function', callback); this.once('response', callback); } var signal = this._options.signal; if (signal) { var owner = this, onAbort = function() { var abortError = new Error('The operation was aborted'); abortError.name = 'AbortError'; abortError.code = 'ABORT_ERR'; abortError.cause = signal.reason; owner.destroy(abortError); }; if (signal.aborted) onAbort(); else { signal.addEventListener('abort', onAbort, { once: true }); this.once('close', function() { signal.removeEventListener('abort', onAbort); }); } } if (!this.destroyed) { this._acquire(); if (this.hasHeader('expect')) this.flushHeaders(); } }
             function validateHeaderName(name, label) { var value = String(name); if (typeof name !== 'string' || !value || !__thaw_http_token(value)) { var error = new TypeError((label || 'Header name') + ' must be a valid HTTP token ["' + value + '"]'); error.code = 'ERR_INVALID_HTTP_TOKEN'; throw error; } return value; } function validateHeaderValue(name, value) { if (value === undefined) { var missing = new TypeError('Invalid value "undefined" for header "' + name + '"'); missing.code = 'ERR_HTTP_INVALID_HEADER_VALUE'; throw missing; } var values = Array.isArray(value) ? value : [value]; for (var item of values) if (!__thaw_http_value_ok(String(item))) { var error = new TypeError('Invalid character in header content ["' + name + '"]'); error.code = 'ERR_INVALID_CHAR'; throw error; } return value; }
             ClientRequest.prototype = Object.create(OutgoingMessage.prototype); ClientRequest.prototype.constructor = ClientRequest; ClientRequest.prototype.setHeader = function(name, value) { name = validateHeaderName(name); validateHeaderValue(name, value); var key = name.toLowerCase(); this._hdrMap[key] = value; this._hdrNames[key] = name; return this; }; ClientRequest.prototype.getHeader = function(name) { return this._hdrMap[String(name).toLowerCase()]; }; ClientRequest.prototype.getHeaders = function() { return Object.assign({}, this._hdrMap); }; ClientRequest.prototype.getHeaderNames = function() { return Object.keys(this._hdrMap); }; ClientRequest.prototype.hasHeader = function(name) { return __thaw_http_has(this._hdrMap, name); }; ClientRequest.prototype.removeHeader = function(name) { var key = String(name).toLowerCase(); delete this._hdrMap[key]; delete this._hdrNames[key]; }; ClientRequest.prototype.flushHeaders = function() {
               if (this._flushed || this.destroyed || this.aborted || this.writableEnded) return;
               this._flushed = true;
               this._dispatch(undefined, true);
             };
             // Like Node, the socket is taken at construction; the head waits for end()/flushHeaders().
             ClientRequest.prototype._acquire = function() {
               var options = Object.assign({}, this._options, { host: this._options.hostname, port: this._options.port, path: this._options.socketPath });
               this._awaitingSocket = true;
               if (this.agent) { this.agent.addRequest(this, options); return; }
               // `options.createConnection(options, oncreate)`: the socket is returned, handed to `oncreate(err, socket)`
               // (now or later), or both; the first one wins. A throw or an `oncreate` error is the request's 'error'.
               var request = this, settled = false, created, deliver = function(error, socket) { if (settled) return; settled = true; request.onSocket(socket, error || undefined); };
               try { created = this._options.createConnection(options, deliver); } catch (error) { deliver(error); return; }
               if (created) deliver(null, created);
             };
             ClientRequest.prototype.onSocket = function(socket, error) { var request = this; globalThis.process.nextTick(function() { request._onSocketNT(socket, error); }); };
             // Node's onSocketNT: a request destroyed while waiting gives an agent's socket back, otherwise destroys it;
             // the socket's own error wins, else 'socket hang up' unless aborted
             ClientRequest.prototype._onSocketNT = function(socket, error) {
               this._awaitingSocket = false;
               // a second addRequest() on an assigned request changes nothing: the first socket carries it (as in Node)
               if (!this._explicitlyDestroyed && !error) { if (!this._socketEmitted) this._open(socket); return; }
               this.destroyed = true;
               var request = this, own, finish = function() { var failure = own || error; if (!failure && !request.aborted) failure = Object.assign(new Error('socket hang up'), { code: 'ECONNRESET' }); request._queueClose(failure); };
               if (socket && !error && this.agent && !socket.destroyed) { socket.emit('free'); finish(); return; }
               if (!socket || socket.closed) { finish(); return; }
               socket.once('error', function(reason) { own = reason; }); socket.once('close', finish);
               this._destroySocket(socket, error || this._destroyError);
             };
             ClientRequest.prototype._frame = function(piece) { return this._chunked ? Buffer.concat([Buffer.from(piece.length.toString(16) + '\r\n'), piece, Buffer.from('\r\n')]) : piece; };
             ClientRequest.prototype._finishStream = function() {
               if (!this._flushedOut || this._streamFinished) return;
               this._streamFinished = true;
               var socket = this._socket, finish = this._finishRequest;
               if (this._chunked) { if (socket.encrypted) socket.end('0\r\n\r\n', finish); else socket.write('0\r\n\r\n', finish); }
               else if (socket.encrypted) socket.end(finish); else finish();
             }; ClientRequest.prototype.write = function(chunk, encoding, callback) { if (typeof encoding === 'function') { callback = encoding; encoding = undefined; } if (this.writableEnded) throw new Error('write after end'); var value = Buffer.isBuffer(chunk) ? chunk : ArrayBuffer.isView(chunk) ? Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength) : chunk instanceof ArrayBuffer ? Buffer.from(chunk) : Buffer.from(String(chunk), encoding); if (this._flushedOut && this._socket && !this._socket.destroyed) return this._socket.write(this._frame(value), typeof callback === 'function' ? callback : undefined) !== false; this._chunks.push(value); if (typeof callback === 'function') queueMicrotask(callback); return true; };
             // llhttp's strict response-head rules, checked per complete line so a bad head fails as soon as Node's would
             function parseError(code, reason, offset, raw) { var error = new Error('Parse Error: ' + reason); error.code = code; error.reason = reason; error.bytesParsed = offset; error.rawPacket = raw; return error; }
             function isChunked(value) { return /(^|,)[ \t]*chunked[ \t]*$/i.test(String(value || '')); }
             function checkResponseHead(buffer, maxHeaderSize) {
               var text = buffer.toString('latin1'), at = 0, number = 0, size = 0, length = false, transfer = false, prefix = text.slice(0, 5);
               function fail(code, reason, offset) { throw parseError(code, reason, offset, buffer); }
               if (prefix !== 'HTTP/'.slice(0, prefix.length)) fail('HPE_INVALID_CONSTANT', 'Expected HTTP/, RTSP/ or ICE/', 0);
               while (true) {
                 var newline = text.indexOf('\n', at);
                 if (newline < 0) { if (number && size + text.length - at > maxHeaderSize) fail('HPE_HEADER_OVERFLOW', 'Header overflow', text.length); return; }
                 var terminated = newline > at && text[newline - 1] === '\r', line = text.slice(at, terminated ? newline - 1 : newline), bare = line.indexOf('\r');
                 if (bare >= 0) fail('HPE_LF_EXPECTED', 'Missing expected LF after ' + (number ? 'header value' : 'response line'), at + bare + 1);
                 if (!terminated) fail('HPE_CR_EXPECTED', 'Missing expected CR after ' + (number ? 'header value' : 'response line'), at + line.length);
                 if (!number) {
                   if (!/^HTTP\/\d\./.test(line)) fail('HPE_INVALID_VERSION', 'Invalid major version', 5);
                   if (!/^HTTP\/\d\.\d/.test(line)) fail('HPE_INVALID_VERSION', 'Invalid minor version', 7);
                   if (!/^HTTP\/\d\.\d +\d{3}($| )/.test(line)) fail('HPE_INVALID_STATUS', 'Invalid status code', 9);
                 } else if (!line) return;
                 else if (/^[ \t]/.test(line)) { if (number === 1) fail('HPE_UNEXPECTED_SPACE', 'Unexpected space after start line', at + 1); size += line.length; }
                 else {
                   var colon = line.indexOf(':'), name = colon < 0 ? line : line.slice(0, colon), invalid = name.search(/[^!#$%&'*+\-.^_`|~0-9A-Za-z]/);
                   if (invalid >= 0 || !name || colon < 0) fail('HPE_INVALID_HEADER_TOKEN', 'Invalid header token', at + (invalid >= 0 ? invalid : name.length));
                   var value = line.slice(colon + 1), control = value.search(/[\x00-\x08\x0a-\x1f\x7f]/), key = name.toLowerCase(), after = at + colon + 1;
                   if (control >= 0) fail('HPE_INVALID_HEADER_TOKEN', 'Invalid header value char', after + control);
                   if (key === 'content-length') {
                     if (transfer) fail('HPE_INVALID_CONTENT_LENGTH', 'Content-Length can\'t be present with Transfer-Encoding', after);
                     if (length) fail('HPE_UNEXPECTED_CONTENT_LENGTH', 'Duplicate Content-Length', after + 1);
                     if (!/^[ \t]*\d+[ \t]*$/.test(value)) fail('HPE_INVALID_CONTENT_LENGTH', 'Invalid character in Content-Length', after + 1);
                     length = true;
                   } else if (key === 'transfer-encoding') {
                     if (length) fail('HPE_INVALID_TRANSFER_ENCODING', 'Transfer-Encoding can\'t be present with Content-Length', after);
                     transfer = true;
                   }
                   size += name.length + value.trim().length;
                 }
                 if (size >= maxHeaderSize) fail('HPE_HEADER_OVERFLOW', 'Header overflow', newline + 1);
                 at = newline + 1; number++;
               }
             }
             function decodeChunked(body) { var offset = 0, output = []; while (offset < body.length) { var line = body.indexOf('\r\n', offset); if (line < 0) throw new Error('Parse Error: Invalid chunk size'); var size = parseInt(body.slice(offset, line).toString(), 16); if (!Number.isFinite(size)) throw new Error('Parse Error: Invalid chunk size'); offset = line + 2; if (size === 0) break; output.push(body.slice(offset, offset + size)); offset += size + 2; } return Buffer.concat(output); }
             var discardDuplicateHeaders = ['age', 'authorization', 'content-length', 'content-type', 'etag', 'expires', 'from', 'host', 'if-modified-since', 'if-unmodified-since', 'last-modified', 'location', 'max-forwards', 'proxy-authorization', 'referer', 'retry-after', 'server', 'user-agent'];
             function parseResponse(buffer, socket, requestOptions) { var marker = buffer.indexOf(Buffer.from('\r\n\r\n')), head = marker < 0 ? '' : buffer.slice(0, marker).toString(), body = marker < 0 ? buffer : buffer.slice(marker + 4), lines = head.split('\r\n'), status = (lines.shift() || '').match(/^HTTP\/(\d+\.\d+)\s+(\d+)(?:\s+(.*))?$/); if (!status) throw new Error('Parse Error: Invalid HTTP response'); var response = new IncomingMessage(socket); response._closeAfterEnd = true; response.httpVersion = status[1]; response.httpVersionMajor = Number(status[1].split('.')[0]); response.httpVersionMinor = Number(status[1].split('.')[1]); response.statusCode = Number(status[2]); response.statusMessage = status[3] || ''; lines = lines.reduce(function(folded, line) { if (folded.length && /^[ \t]/.test(line)) folded[folded.length - 1] += line; else folded.push(line); return folded; }, []); lines.forEach(function(line) { var colon = line.indexOf(':'); if (colon < 0) return; var name = line.slice(0, colon), key = name.toLowerCase(), value = line.slice(colon + 1).trim(); response.rawHeaders.push(name, value); (response.headersDistinct[key] || (response.headersDistinct[key] = [])).push(value); if (key === 'set-cookie') response.headers[key] = response.headersDistinct[key].slice(); else if (discardDuplicateHeaders.indexOf(key) >= 0 && !(requestOptions && requestOptions.joinDuplicateHeaders)) response.headers[key] = response.headersDistinct[key][0]; else response.headers[key] = response.headersDistinct[key].join(key === 'cookie' ? '; ' : ', '); }); if (isChunked(response.headers['transfer-encoding'])) body = decodeChunked(body); return { response: response, body: body }; }
             ClientRequest.prototype.setTimeout = function(timeout, callback) { if (this.destroyed) return this; this.timeout = Math.max(0, Number(timeout) || 0); if (this.timeout > 2147483647) { globalThis.process.emitWarning(this.timeout + ' does not fit into a 32-bit signed integer.\nTimer duration was truncated to 2147483647.', 'TimeoutOverflowWarning'); this.timeout = 2147483647; } if (typeof callback === 'function') this.once('timeout', callback); var request = this, milliseconds = this.timeout; if (this._socketEmitted) { if (this.socket && this.socket.setTimeout) this._socketTimeout(this.socket, milliseconds); } else this.once('socket', function(socket) { if (socket.setTimeout) request._socketTimeout(socket, milliseconds); }); return this; }; ClientRequest.prototype._listenTimeout = function(socket) { if (this.timeoutCb) return; var request = this; this.timeoutCb = function() { if (!request._explicitlyDestroyed) request.emit('timeout'); }; socket.once('timeout', this.timeoutCb); };
             ClientRequest.prototype._socketTimeout = function(socket, milliseconds) { this._listenTimeout(socket); if (socket.connecting) socket.once('connect', function() { socket.setTimeout(milliseconds); }); else socket.setTimeout(milliseconds); }; ClientRequest.prototype.clearTimeout = function(callback) { if (typeof callback === 'function') this.removeListener('timeout', callback); if (this.socket && this.socket.setTimeout) this.socket.setTimeout(0); this.timeout = 0; };
             ClientRequest.prototype.setNoDelay = ClientRequest.prototype.setSocketKeepAlive = function() { return this; };
             ClientRequest.prototype._queueClose = function(error) { if (error && !this._destroyError) this._destroyError = error; if (this._closeQueued) return; this._closeQueued = true; var request = this; queueMicrotask(function() { var thrown, hasThrown = false; if (request._destroyError && !request._terminalErrorSent) { request._terminalErrorSent = true; try { request.emit('error', request._destroyError); } catch (reason) { thrown = reason; hasThrown = true; } } try { request.emit('close'); } catch (reason) { if (!hasThrown) { thrown = reason; hasThrown = true; } } if (hasThrown) throw thrown; }); };
             ClientRequest.prototype._implicitHeader = function() {}; ClientRequest.prototype._destroySocket = function(socket, error) { if (!socket || this._destroyedSocket === socket) return; this._destroyedSocket = socket; socket.destroy(error); };
             ClientRequest.prototype.destroy = function(error) { if (this._explicitlyDestroyed || this.destroyed) return this; if (!error && !this._gotResponse && !this._upgraded && !this._noHangUp && this._socketEmitted) error = Object.assign(new Error('socket hang up'), { code: 'ECONNRESET' }); this._explicitlyDestroyed = this.destroyed = true; if (error && !this._destroyError) this._destroyError = error; this._errored = this._destroyError; this._chunks.length = 0; var thrown, hasThrown = false; try { if (this._destroyCleanup) this._destroyCleanup(this._destroyError); } catch (reason) { thrown = reason; hasThrown = true; } try { if (this.socket) this._destroySocket(this.socket, this._destroyError); } catch (reason) { if (!hasThrown) { thrown = reason; hasThrown = true; } } if (!this._awaitingSocket) this._queueClose(); if (hasThrown) throw thrown; return this; };
             ClientRequest.prototype.abort = function() { if (this.aborted) return this; this.aborted = true; var thrown, hasThrown = false; try { this.emit('abort'); } catch (reason) { thrown = reason; hasThrown = true; } try { this.destroy(); } catch (reason) { if (!hasThrown) { thrown = reason; hasThrown = true; } } if (hasThrown) throw thrown; return this; };
             ClientRequest.prototype.end = function(chunk, encoding, callback) {
               if (this.destroyed || this.aborted) return this;
               if (typeof chunk === 'function') { callback = chunk; chunk = undefined; }
               else if (typeof encoding === 'function') { callback = encoding; encoding = undefined; }
               this._priorWrites = this._chunks.length;
               if (chunk !== undefined && chunk !== null) this.write(chunk, encoding);
               if (this.writableEnded) return this;
               this.finished = this.writableEnded = true;
               if (this._flushed) { this._endCallback = callback; this._finishStream(); return this; }
               return this._dispatch(callback, false);
             };
             ClientRequest.prototype._dispatch = function(callback, streaming) {
               var request = this, body = streaming ? Buffer.alloc(0) : Buffer.concat(this._chunks);
               var framed = !this.hasHeader('content-length') && !this.hasHeader('transfer-encoding'), framing = '', bodyless = ['GET', 'HEAD', 'DELETE', 'OPTIONS', 'TRACE', 'CONNECT'].indexOf(String(this.method).toUpperCase()) >= 0;
               var userChunked = !streaming && /chunked/i.test(String(this.getHeader('transfer-encoding') || ''));
               if (userChunked || (!streaming && framed && this._priorWrites > 0 && !bodyless)) {
                 if (!userChunked) framing = 'Transfer-Encoding: chunked\r\n';
                 body = Buffer.concat(this._chunks.map(function(piece) { return piece.length ? Buffer.concat([Buffer.from(piece.length.toString(16) + '\r\n'), piece, Buffer.from('\r\n')]) : Buffer.alloc(0); }).concat([Buffer.from('0\r\n\r\n')]));
               } else if (this.method !== 'CONNECT' && (body.length || (!bodyless && !streaming)) && framed) framing ='Content-Length: ' + body.length + '\r\n';
               else if (streaming && framed && !bodyless) framing = 'Transfer-Encoding: chunked\r\n';
               this._chunked = streaming && (framing !== '' ? true : /chunked/i.test(String(this.getHeader('transfer-encoding') || '')));
               if (!this.hasHeader('connection')) this.setHeader('Connection', this.shouldKeepAlive ? 'keep-alive' : 'close');
               else if (/close/i.test(String(this.getHeader('connection')))) this.shouldKeepAlive = false;
               var head = this.method + ' ' + this.path + ' HTTP/1.1\r\n' + Object.keys(this._hdrMap).map(function(key) { var value = request._hdrMap[key], name = request._hdrNames[key]; return Array.isArray(value) ? value.map(function(item) { return name + ': ' + item; }).join('\r\n') : name + ': ' + value; }).join('\r\n') + '\r\n' + framing + '\r\n';
               this._outgoing = [head, body, streaming, callback];
               if (this._ready) this._ready();
               return this;
             };
             // Node's tickOnSocket: the socket becomes this request's
             ClientRequest.prototype._open = function(socket) {
               var request = this, agent = this.agent, connected = socket.connecting === false && Boolean(socket._handle), sent = false;
               var pending = Buffer.alloc(0), response = null, remaining = null, chunkSize = null, ended = false, upgraded = false, failed = false, inputEnded = false, processing = 0, onResponseTimeout = null;
               function closeRequest() { request.destroyed = true; if (response) { response._bodyResume = null; response._bodyReadGate = null; } if (response && response.complete && !response.destroyed && !response.readableEnded && !request._destroyError) response.once('close', function() { request._queueClose(); }); else request._queueClose(); }
               function failResponse(error, quiet) {
                 if (failed || upgraded) return;
                 failed = true;
                 var thrown, hasThrown = false;
                 var synthetic = Boolean(response) && (quiet === true || response.destroyed === true || request.aborted === true) && !request._destroyError && Boolean(error) && error.code === 'ECONNRESET' && error.message === 'aborted'; function notify(target, event, value) { try { if (event === 'error') target.emit(event, value); else target.emit(event); } catch (caught) { if (!hasThrown) { thrown = caught; hasThrown = true; } } }
                 var destroyedHere = Boolean(response) && !ended && !response.destroyed;
                 if (destroyedHere) try { response.destroy(error); } catch (reason) { thrown = reason; hasThrown = true; } if (response) { response._bodyResume = null; response._bodyReadGate = null; }
                 if (destroyedHere) { if (!synthetic) request._destroyError = request._destroyError || error; else request._terminalErrorSent = true; }
                 else { request._terminalErrorSent = true; if (!synthetic || request._destroyError) notify(request, 'error', request._destroyError || error); }
                 closeRequest();
                 if (hasThrown) throw thrown;
               }
               function finishResponse() { if (!response || ended || failed || response.aborted || request.destroyed) return; ended = true; response.complete = true; response._finishBody(); }
               // Node's responseOnEnd / responseKeepAlive: hand the socket back once the response ended and the request
               // is fully written
               function release() {
                 if (upgraded || failed || request.destroyed || request.aborted || socket.destroyed || inputEnded) return;
                 if (request.timeoutCb) socket.removeListener('timeout', request.timeoutCb); if (onResponseTimeout) socket.removeListener('timeout', onResponseTimeout);
                 if (!request.shouldKeepAlive) { if (request.writableEnded) socket.end(); return; }
                 if (!sent || pending.length) return;
                 socket.removeListener('error', onError); socket.removeListener('data', onData); socket.removeListener('end', onEnd); socket.removeListener('close', onClose);
                 if (request.timeoutCb) { socket.setTimeout(0); request.timeoutCb = null; }
                 socket.parser = null; request.destroyed = true; response.socket = null;
                 globalThis.process.nextTick(function() { if (!request._closeQueued) { request._closeQueued = true; request.emit('close'); } socket.emit('free'); });
               }
               function emitBody(value) {
                 if (!value.length || ended || failed || response.aborted || request.destroyed) return 0;
                 if (remaining !== null) {
                   var count = Math.min(remaining, value.length), accepted = response._queueBody(value.subarray(0, count));
                   remaining -= accepted; if (remaining === 0) finishResponse(); return accepted;
                 }
                 return response._queueBody(value);
               }
               function parseTrailers(block) {
                 response.trailersDistinct = {};
                 if (!block) return;
                 block.split('\r\n').forEach(function(line) {
                   var colon = line.indexOf(':'); if (colon < 0) return;
                   var name = line.slice(0, colon), key = name.toLowerCase(), value = line.slice(colon + 1).trim();
                   response.rawTrailers.push(name, value);
                   (response.trailersDistinct[key] || (response.trailersDistinct[key] = [])).push(value);
                   if (key === 'set-cookie') response.trailers[key] = response.trailersDistinct[key].slice();
                   else response.trailers[key] = response.trailersDistinct[key].join(', ');
                 });
               }
               function consume() {
                 while (!response && !request._explicitlyDestroyed) {
                   if (pending.length && request._options.insecureHTTPParser !== true) checkResponseHead(pending, request._options.maxHeaderSize || 16384);
                   var marker = pending.indexOf(Buffer.from('\r\n\r\n')); if (marker < 0) return;
                   var parsed = parseResponse(pending.subarray(0, marker + 4), socket, request._options), candidate = parsed.response;
                   pending = pending.subarray(marker + 4);
                   if (candidate.statusCode >= 100 && candidate.statusCode < 200 && candidate.statusCode !== 101) {
                     var information = { statusCode: candidate.statusCode, statusMessage: candidate.statusMessage, httpVersion: candidate.httpVersion, httpVersionMajor: Number(candidate.httpVersion.split('.')[0]), httpVersionMinor: Number(candidate.httpVersion.split('.')[1]), headers: candidate.headers, rawHeaders: candidate.rawHeaders };
                     request.emit('information', information); if (request._explicitlyDestroyed || failed) return; if (candidate.statusCode === 100) request.emit('continue');
                     continue;
                   }
                   // 101, and any final response to CONNECT: the socket leaves HTTP and belongs to the listener
                   if (candidate.statusCode === 101 || request.method === 'CONNECT') {
                     upgraded = true; request._upgraded = true; candidate.complete = true; Object.defineProperty(candidate, 'req', { value: request, writable: true, configurable: true });
                     var headBytes = pending; pending = Buffer.alloc(0); var event = request.method === 'CONNECT' ? 'connect' : 'upgrade';
                     socket.removeListener('data', onData); socket.removeListener('end', onEnd); socket.removeListener('error', onError); socket.removeListener('close', onClose);
                     if (request.timeoutCb) socket.removeListener('timeout', request.timeoutCb);
                     socket.emit('agentRemove'); socket._httpMessage = null; socket.parser = null; request.res = candidate;
                     try { if (request.listenerCount(event)) request.emit(event, candidate, socket, headBytes); else socket.destroy(); } finally { request.destroyed = true; request._queueClose(); }
                     return;
                   }
                   response = candidate; Object.defineProperty(response, 'req', { value: request, writable: true, configurable: true }); response.trailersDistinct = {}; response._bodyReadGate = updateGate; response._bodyResume = process; response.once('end', release);
                   onResponseTimeout = function() { candidate.emit('timeout'); }; socket.on('timeout', onResponseTimeout);
                   var length = response.headers['content-length']; remaining = length === undefined ? null : Math.max(0, Number(length));
                   var framed = request.method === 'HEAD' || [204, 304].indexOf(response.statusCode) >= 0 || length !== undefined || isChunked(response.headers['transfer-encoding']), peer = String(response.headers.connection || '');
                   if (!framed || !(response.httpVersion === '1.1' ? !/close/i.test(peer) : /keep-alive/i.test(peer))) request.shouldKeepAlive = false;
                   request.res = response; request._gotResponse = true; if (!request.emit('response', response)) response._dump();
                   if (failed || response.aborted || request.destroyed) return;
                   if (request.method === 'HEAD' || [101, 204, 304].indexOf(response.statusCode) >= 0) { finishResponse(); pending = Buffer.alloc(0); return; }
                   if (remaining === 0) { finishResponse(); return; }
                 }
                 if (ended) return;
                 if (isChunked(response.headers['transfer-encoding'])) {
                   while (!ended) {
                     if (chunkSize === 0) {
                       if (pending.length >= 2 && pending[0] === 13 && pending[1] === 10) { pending = pending.subarray(2); parseTrailers(''); finishResponse(); return; }
                       var trailerEnd = pending.indexOf(Buffer.from('\r\n\r\n')); if (trailerEnd < 0) return;
                       parseTrailers(pending.subarray(0, trailerEnd).toString()); pending = pending.subarray(trailerEnd + 4); finishResponse(); return;
                     }
                     if (chunkSize === null) {
                       var line = pending.indexOf('\n'), extension = pending.indexOf(';');
                       if (extension >= 0 && (line < 0 ? pending.length : line) - extension > 16384) throw parseError('HPE_CHUNK_EXTENSIONS_OVERFLOW', 'Chunk extensions overflow', pending.length, pending);
                       if (line < 0) return;
                       var sizeLine = pending.subarray(0, line).toString('latin1'), sizeToken = sizeLine.split(';')[0].trim();
                       if (!/^[0-9a-f]+$/i.test(sizeToken) || !Number.isSafeInteger(parseInt(sizeToken, 16))) throw parseError('HPE_INVALID_CHUNK_SIZE', 'Invalid character in chunk size', 0, pending);
                       if (sizeLine[sizeLine.length - 1] !== '\r') throw parseError('HPE_CR_EXPECTED', 'Missing expected CR after chunk ' + (sizeLine.indexOf(';') >= 0 ? 'extension name' : 'size'), line, pending);
                       chunkSize = parseInt(sizeToken, 16);
                       pending = pending.subarray(line + 1); if (chunkSize === 0) continue;
                     }
                     if (chunkSize === -1) { if (pending.length < 2) return; if (pending[0] !== 13 || pending[1] !== 10) throw parseError('HPE_STRICT', 'Expected LF after chunk data', 0, pending); pending = pending.subarray(2); chunkSize = null; continue; }
                     if (!pending.length) return;
                     var accepted = emitBody(pending.subarray(0, Math.min(chunkSize, pending.length)));
                     pending = pending.subarray(accepted); chunkSize -= accepted;
                     if (!accepted) return;
                     if (chunkSize === 0) chunkSize = -1;
                   }
                 } else { if (pending.length) { var accepted = emitBody(pending); pending = pending.subarray(accepted); } }
               }
               // not enumerable: request -> socket -> request must not look cyclic to a value copy
               Object.defineProperty(socket, '_httpMessage', { value: request, writable: true, configurable: true });
               var onError = function(error) { if (request._explicitlyDestroyed || request._terminalErrorSent) return; if (upgraded) { request.destroyed = true; request.emit('error', error); return; } var thrown, hasThrown = false; try { failResponse(error); } catch (reason) { thrown = reason; hasThrown = true; } try { request._destroySocket(socket, error); } catch (reason) { if (!hasThrown) { thrown = reason; hasThrown = true; } } if (hasThrown) throw thrown; }; socket.on('error', onError);
               var transmit = function(head, body, streaming, callback) { var finishRequest = function() { if (request.destroyed || request.aborted || failed) return; try { request.emit('finish'); var done = streaming ? request._endCallback : callback; if (!request.destroyed && !request.aborted && typeof done === 'function') done(); sent = true; if (response && response.readableEnded) release(); } catch (error) { try { request._noHangUp = true; request.destroy(); } catch (_) {} request._queueClose(); throw error; } }; try { request.headersSent = true; if (streaming) { request._socket = socket; request._finishRequest = finishRequest; var queued = request._chunks.splice(0).map(function(piece) { return request._frame(piece); }); socket.write(Buffer.concat([Buffer.from(head)].concat(queued))); request._flushedOut = true; if (request.writableEnded) request._finishStream(); } else { var packet = Buffer.concat([Buffer.from(head), body]); if (socket.encrypted && request.method !== 'CONNECT') socket.end(packet, finishRequest); else socket.write(packet, finishRequest); } } catch (error) { var thrown, hasThrown = false; try { failResponse(error); } catch (reason) { thrown = reason; hasThrown = true; } try { request._destroySocket(socket, error); } catch (reason) { if (!hasThrown) { thrown = reason; hasThrown = true; } } if (hasThrown) throw thrown; return; }  };
               // sent once the socket is both assigned and connected and end()/flushHeaders() has built the head
               request._ready = function() { var outgoing = request._outgoing; if (!outgoing || !connected || !request._socketEmitted || request.destroyed || request.aborted || failed || socket.destroyed) return; request._outgoing = null; transmit.apply(null, outgoing); };
               if (!connected) socket.once('connect', function() { connected = true; request._ready(); });
               function updateGate() { if (socket && typeof socket._setHttpReadPaused === 'function') socket._setHttpReadPaused(Boolean(response && !failed && !upgraded && (response._bodyBytes >= 16384 || response._blockedPipes()))); }
               request._destroyCleanup = function(error) { pending = Buffer.alloc(0); if (response) { response._bodyResume = null; response._bodyReadGate = null; } if (!response || ended || failed || upgraded) return; var failure = error || Object.assign(new Error('aborted'), { code: 'ECONNRESET' }); failResponse(failure, !error); };
               function checkInputEnd() { if (!inputEnded || failed || upgraded || request._explicitlyDestroyed) return; if (!response) { if (pending.length) throw parseError('HPE_INVALID_EOF_STATE', 'Invalid EOF state', pending.length, pending); throw Object.assign(new Error('socket hang up'), { code: 'ECONNRESET' }); } if (!ended && response._bodyBytes >= 16384 && pending.length) return; if (request.destroyed && !ended) { var stopped = new Error('aborted'); stopped.code = 'ECONNRESET'; throw stopped; } if (!ended && (isChunked(response.headers['transfer-encoding']) || remaining > 0)) { var error = new Error('aborted'); error.code = 'ECONNRESET'; throw error; } if (!ended) finishResponse(); closeRequest(); }
               function process() { if (failed || upgraded || request._explicitlyDestroyed) return; try { processing++; try { consume(); } finally { processing--; } if (!processing && ended && pending.length && request.method !== 'HEAD' && request._options.insecureHTTPParser !== true) checkResponseHead(pending, request._options.maxHeaderSize || 16384); checkInputEnd(); updateGate(); } catch (error) { if (String(error && error.code).indexOf('HPE_') === 0) { socket.removeListener('data', onData); socket.removeListener('end', onEnd); } var thrown = error, hasThrown = failed;if (!failed) try { failResponse(error); } catch (reason) { thrown = reason; hasThrown = true; } try { request._destroySocket(socket, error); } catch (reason) { if (!hasThrown) { thrown = reason; hasThrown = true; } } if (hasThrown) throw thrown; } }
               var onData = function(data) { if (upgraded || failed || request.destroyed) return; pending = Buffer.concat([pending, Buffer.from(data)]); process(); }; socket.on('data', onData);
               var onEnd = function() { if (upgraded || failed) return; inputEnded = true; process(); }; socket.on('end', onEnd);
               var onClose = function() { if (request._explicitlyDestroyed || upgraded) { request._queueClose(); return; } if (inputEnded && !failed && !ended && response && response._bodyBytes >= 16384 && pending.length) return; if (!failed && !ended) { if (!response && request.destroyed) { closeRequest(); return; } var error = new Error('aborted'); error.code = 'ECONNRESET'; failResponse(error); } else closeRequest(); }; socket.on('close', onClose);
               request.socket = request.connection = socket; request._socketEmitted = true;
               try {
                 var own = request._options.timeout, idle = own !== undefined ? Number(own) : agent && agent.options && agent.options.timeout;
                 if (idle !== undefined && socket.setTimeout) { request._listenTimeout(socket); if (!agent) socket.setTimeout(idle); }
                 request.emit('socket', socket);
               } catch (error) { try { request.destroy(error); } catch (_) {} throw error; }
               request._ready();
             };
             function request(input, options, callback) { return new ClientRequest(input, options, callback); } function get(input, options, callback) { var result = request(input, options, callback); result.end(); return result; }
             var httpDateSecond = -1, httpDateText = ''; function httpDateNow() { var second = Math.floor(Date.now() / 1000); if (second !== httpDateSecond) { httpDateText = new Date(second * 1000).toUTCString(); httpDateSecond = second; } return httpDateText; }
             function ServerResponse(request) { OutgoingMessage.call(this); this.req = request; this.socket = this.connection = request.socket; this.statusCode = 200; this.statusMessage = null; this.sendDate = true; this.headersSent = false; this.finished = false; this.writableEnded = false; var connectionValue = (request.headers || {}).connection, connectionTokens = connectionValue ? String(connectionValue).toLowerCase().split(',').map(function(token) { return token.trim(); }) : ['']; this._keepAlive = request.httpVersion === '1.1' ? connectionTokens.indexOf('close') < 0 : request.httpVersion === '1.0' && connectionTokens.indexOf('keep-alive') >= 0 && connectionTokens.indexOf('close') < 0; this._hdrMap = Object.create(null); this._hdrNames = Object.create(null); this._chunks = []; this._header = null; this._hasBody = !(request && request.method === 'HEAD'); this.assignSocket = function(socket) { if (socket && socket._httpMessage) throw codedError(Error, 'ERR_HTTP_SOCKET_ASSIGNED', 'ServerResponse has an already assigned socket'); this.socket = this.connection = socket; if (socket) socket._httpMessage = this; }; this.detachSocket = function(socket) { if (!socket || this.socket === socket) { if (socket) socket._httpMessage = null; this.socket = this.connection = null; } }; }
             ServerResponse.prototype = Object.create(OutgoingMessage.prototype); ServerResponse.prototype.constructor = ServerResponse;
             ServerResponse.prototype.setHeader = function(name, value) { if (this.headersSent) { var error = new Error('Cannot set headers after they are sent to the client'); error.code = 'ERR_HTTP_HEADERS_SENT'; throw error; } return ClientRequest.prototype.setHeader.call(this, name, value); };
             ServerResponse.prototype.getHeader = ClientRequest.prototype.getHeader; ServerResponse.prototype.getHeaders = ClientRequest.prototype.getHeaders; ServerResponse.prototype.getHeaderNames = ClientRequest.prototype.getHeaderNames; ServerResponse.prototype.hasHeader = ClientRequest.prototype.hasHeader;
             ServerResponse.prototype.removeHeader = function(name) { if (this.headersSent) { var error = new Error('Cannot remove headers after they are sent to the client'); error.code = 'ERR_HTTP_HEADERS_SENT'; throw error; } return ClientRequest.prototype.removeHeader.call(this, name); };
             ServerResponse.prototype.writeHead = function(statusCode, statusMessage, headers) { if (this.headersSent) { var error = new Error('Cannot write headers after they are sent to the client'); error.code = 'ERR_HTTP_HEADERS_SENT'; throw error; } this.statusCode = Number(statusCode); if (this.statusCode === 204 || this.statusCode === 304 || (this.statusCode >= 100 && this.statusCode <= 199)) this._hasBody = false; if (typeof statusMessage === 'object') { headers = statusMessage; statusMessage = undefined; } if (statusMessage !== undefined) this.statusMessage = String(statusMessage); if (Array.isArray(headers)) { var pairs = headers.length && Array.isArray(headers[0]) ? headers : headers.reduce(function(list, item, index) { if (index % 2 === 0) list.push([item]); else list[list.length - 1].push(item); return list; }, []), grouped = Object.create(null), order = []; pairs.forEach(function(pair) { var key = String(pair[0]).toLowerCase(); if (!(key in grouped)) { grouped[key] = { name: pair[0], values: [] }; order.push(key); } grouped[key].values.push(pair[1]); }); order.forEach(function(key) { ClientRequest.prototype.setHeader.call(this, grouped[key].name, grouped[key].values.length > 1 ? grouped[key].values : grouped[key].values[0]); }, this); } else if (headers) for (var name of Object.keys(headers)) ClientRequest.prototype.setHeader.call(this, name, headers[name]); this._wireStatusCode = this.statusCode; this._wireStatusMessage = this.statusMessage; this._header = 'HTTP/1.1 ' + this.statusCode + ' ' + (this._wireStatusMessage === null ? (STATUS_CODES[this.statusCode] || '') : this._wireStatusMessage) + '\r\n'; this.headersSent = true; return this; };
             ServerResponse.prototype._implicitHeader = function() { this.writeHead(this.statusCode); }; ServerResponse.prototype._head = function(streaming) { var text = this._headText(streaming); return text === '' ? Buffer.alloc(0) : Buffer.from(text); }; ServerResponse.prototype._headText = function(streaming) { if (!this.headersSent) this.writeHead(this.statusCode); if (this._headerWritten) return ''; var status = this._wireStatusCode, hasBody = this.req.method !== 'HEAD' && !(status >= 100 && status < 200) && status !== 204 && status !== 205 && status !== 304; if ((status >= 100 && status < 200) || status === 204) { ClientRequest.prototype.removeHeader.call(this, 'Content-Length'); ClientRequest.prototype.removeHeader.call(this, 'Transfer-Encoding'); } else if (status === 205) { ClientRequest.prototype.removeHeader.call(this, 'Transfer-Encoding'); ClientRequest.prototype.setHeader.call(this, 'Content-Length', '0'); } var bodyDelimitedByClose = hasBody && this.req.httpVersion === '1.0' && !this.hasHeader('content-length') && !this.hasHeader('transfer-encoding'); if (bodyDelimitedByClose) this._keepAlive = false; if (this.sendDate && status >= 200 && !this.hasHeader('date')) ClientRequest.prototype.setHeader.call(this, 'Date', httpDateNow()); if (!this.hasHeader('connection')) ClientRequest.prototype.setHeader.call(this, 'Connection', this._keepAlive ? 'keep-alive' : 'close'); if (this._keepAlive && this.req.socket && this.req.socket._httpKeepAliveTimeout && !this.hasHeader('keep-alive')) ClientRequest.prototype.setHeader.call(this, 'Keep-Alive', 'timeout=' + Math.floor(this.req.socket._httpKeepAliveTimeout / 1000)); if (streaming && hasBody && !bodyDelimitedByClose && !this.hasHeader('content-length') && !this.hasHeader('transfer-encoding')) ClientRequest.prototype.setHeader.call(this, 'Transfer-Encoding', 'chunked'); this._wireHasBody = hasBody; this._wireChunked = hasBody && String(this.getHeader('transfer-encoding') || '').toLowerCase().indexOf('chunked') >= 0; var message = this._wireStatusMessage === null ? (STATUS_CODES[status] || '') : this._wireStatusMessage, response = __thaw_http_head(status, message, this._hdrMap, this._hdrNames); this._headerWritten = this.headersSent = true; return response; };
             ServerResponse.prototype.flushHeaders = function() { var head = this._head(true); if (head.length) this.socket.write(head); return this; };
             ServerResponse.prototype.write = function(chunk, encoding, callback) { if (typeof encoding === 'function') { callback = encoding; encoding = undefined; } if (this.writableEnded) throw new Error('write after end'); var value = Buffer.isBuffer(chunk) ? chunk : ArrayBuffer.isView(chunk) ? Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength) : chunk instanceof ArrayBuffer ? Buffer.from(chunk) : Buffer.from(String(chunk), encoding), head = this._head(true), packet = !this._wireHasBody || !value.length ? head : this._wireChunked ? Buffer.concat([head, Buffer.from(value.length.toString(16) + '\r\n'), value, Buffer.from('\r\n')]) : Buffer.concat([head, value]); this._streaming = true; if (!this._wireHasBody) { if (packet.length) this.socket.write(packet); if (typeof callback === 'function') globalThis.process.nextTick(callback); } else if (packet.length || callback) this.socket.write(packet, undefined, callback); return true; };
             ServerResponse.prototype.end = function(chunk, encoding, callback) { if (typeof chunk === 'function') { callback = chunk; chunk = undefined; } else if (typeof encoding === 'function') { callback = encoding; encoding = undefined; } if (this.writableEnded) return this; if (this._streaming || this._headerWritten || String(this.getHeader('transfer-encoding') || '').toLowerCase().indexOf('chunked') >= 0) { if (chunk !== undefined && chunk !== null) this.write(chunk, encoding); var head = this._head(true); this.finished = this.writableEnded = true; var streamed = this, terminal = this._wireChunked ? Buffer.from('0\r\n\r\n') : Buffer.alloc(0), packet = head.length ? Buffer.concat([head, terminal]) : terminal, streamFinished = function() { if (typeof callback === 'function') callback(); streamed.emit('finish'); streamed._emitClose(); }; if (this._keepAlive) { this.socket.write(packet, undefined, streamFinished); if (this._reuse) this._reuse(); } else { this.socket.end(packet, streamFinished); if (this.req && typeof this.req._bodyReadGate === 'function') this.req._bodyReadGate(); } return this; } var textBody = typeof chunk === 'string' && (encoding === undefined || encoding === 'utf8') ? chunk : null, body = textBody !== null ? null : chunk === undefined || chunk === null ? Buffer.alloc(0) : Buffer.isBuffer(chunk) ? chunk : ArrayBuffer.isView(chunk) ? Buffer.from(chunk.buffer, chunk.byteOffset, chunk.byteLength) : chunk instanceof ArrayBuffer ? Buffer.from(chunk) : Buffer.from(String(chunk), encoding); var status = this.headersSent ? this._wireStatusCode : this.statusCode; if (!this.hasHeader('content-length') && !this.hasHeader('transfer-encoding') && !(status >= 100 && status < 200) && status !== 204 && status !== 304 && this.req.httpVersion !== '1.0') ClientRequest.prototype.setHeader.call(this, 'Content-Length', String(textBody !== null ? Buffer.byteLength(textBody) : body.length)); this.finished = this.writableEnded = true; var target = this, headText = this._headText(false), packet = textBody !== null ? Buffer.from(this._wireHasBody ? headText + textBody : headText) : this._wireHasBody ? Buffer.concat([headText === '' ? Buffer.alloc(0) : Buffer.from(headText), body]) : (headText === '' ? Buffer.alloc(0) : Buffer.from(headText)), finished = function() { if (typeof callback === 'function') callback(); target.emit('finish'); target._emitClose(); }; if (this._keepAlive) { this.socket.write(packet, undefined, finished); if (this._reuse) this._reuse(); } else { this.socket.write(packet); this.socket.end(Buffer.alloc(0), finished); if (this.req && typeof this.req._bodyReadGate === 'function') this.req._bodyReadGate(); } return this; };
             ServerResponse.prototype._emitClose = function() { if (this._closeEmitted) return; this._closeEmitted = true; this.destroyed = true; this.emit('close'); }; ServerResponse.prototype.writeContinue = function() { if (this.socket) this.socket.write('HTTP/1.1 100 Continue\r\n\r\n'); }; ServerResponse.prototype.destroy = function(error) { if (this.destroyed) return this; this.destroyed = true; this._errored = error; if (this.socket) this.socket.destroy(error); return this; };
             var httpHeadEnd = Buffer.from('\r\n\r\n'); function parseRequest(buffer, socket) { var marker = buffer.indexOf(httpHeadEnd), head = marker < 0 ? buffer.toString() : buffer.slice(0, marker).toString(), body = marker < 0 ? Buffer.alloc(0) : buffer.slice(marker + 4), fast = __thaw_http_parse_head(head); if (fast) { var quick = new IncomingMessage(socket); quick.method = fast[0]; quick.url = fast[1]; quick.httpVersion = fast[2]; quick.httpVersionMajor = Number(fast[2].split('.')[0]); quick.httpVersionMinor = Number(fast[2].split('.')[1]); quick.rawHeaders = fast[3]; quick.headers = fast[4]; quick.headersDistinct = fast[5]; return { request: quick, body: body }; } var lines = head.split('\r\n'), start = (lines.shift() || '').match(/^(\S+)\s+(\S+)\s+HTTP\/(\d+\.\d+)$/); if (!start) throw new Error('Parse Error: Invalid HTTP request'); var message = new IncomingMessage(socket); message.method = start[1]; message.url = start[2]; message.httpVersion = start[3]; message.httpVersionMajor = Number(start[3].split('.')[0]); message.httpVersionMinor = Number(start[3].split('.')[1]); lines.forEach(function(line) { var colon = line.indexOf(':'); if (colon < 0) return; var name = line.slice(0, colon), key = name.toLowerCase(), value = line.slice(colon + 1).trim(); message.rawHeaders.push(name, value); (message.headersDistinct[key] || (message.headersDistinct[key] = [])).push(value); message.headers[key] = message.headersDistinct[key].join(key === 'cookie' ? '; ' : ', '); }); return { request: message, body: body }; }
             function Server(options, listener) {
               if (!(this instanceof Server)) return new Server(options, listener);
               EventEmitter.call(this);
               if (typeof options === 'function') { listener = options; options = {}; }
               options = options || {};
               function validateServerInteger(value, name, min) { if (typeof value !== 'number') throw argTypeError(name, 'of type number', value); if (!Number.isInteger(value)) throw codedError(RangeError, 'ERR_OUT_OF_RANGE', 'The value of "' + name + '" is out of range. It must be an integer. Received ' + value); if (value < min || value > 9007199254740991) throw codedError(RangeError, 'ERR_OUT_OF_RANGE', 'The value of "' + name + '" is out of range. It must be >= ' + min + ' && <= 9007199254740991. Received ' + value); return value; }
               if (options.requestTimeout !== undefined) validateServerInteger(options.requestTimeout, 'requestTimeout', 0); if (options.headersTimeout !== undefined) validateServerInteger(options.headersTimeout, 'headersTimeout', 0); if (options.keepAliveTimeout !== undefined) validateServerInteger(options.keepAliveTimeout, 'keepAliveTimeout', 0); if (options.connectionsCheckingInterval !== undefined) validateServerInteger(options.connectionsCheckingInterval, 'connectionsCheckingInterval', 1);
               this.requestTimeout = options.requestTimeout === undefined ? 300000 : options.requestTimeout; this.headersTimeout = options.headersTimeout === undefined ? Math.min(60000, this.requestTimeout) : options.headersTimeout; this.keepAliveTimeout = options.keepAliveTimeout === undefined ? 5000 : options.keepAliveTimeout;
               if (this.requestTimeout > 0 && this.headersTimeout > 0 && this.headersTimeout > this.requestTimeout) throw codedError(RangeError, 'ERR_OUT_OF_RANGE', 'The value of "headersTimeout" is out of range. It must be <= requestTimeout. Received ' + this.headersTimeout);
               this._shouldUpgrade = typeof options.shouldUpgradeCallback === 'function' ? options.shouldUpgradeCallback : null;
               this.maxHeadersCount = null; this.listening = false; this.timeout = 0;
               var transport = options._transport || net, server = this, accept = function(socket) {
                 socket._httpKeepAliveTimeout = server.keepAliveTimeout;
                 (server._sockets || (server._sockets = new Set())).add(socket); socket.once('close', function() { server._sockets.delete(socket); });
                 var pending = Buffer.alloc(0), active = null, terminal = false, inputEnded = false, draining = false, rerun = false, socketClosed = false, handlerThrew = null; socket._httpIdle = function() { return !active && !pending.length && !terminal; }; if (server.timeout) socket.setTimeout(server.timeout); socket.on('timeout', function() { if (!server.emit('timeout', socket)) socket.destroy(); });
                 var idleTimer = null, waitTimer = null, timerPhase = null, reqStart = null, fresh = true;
                 function stopTimer(timer) { if (timer) clearTimeout(timer); return null; }
                 function stopTimers() { idleTimer = stopTimer(idleTimer); waitTimer = stopTimer(waitTimer); timerPhase = null; }
                 function limit(ms) { return ms > 0 ? ms : Infinity; }
                 function expire() { stopTimers(); if (terminal || socket.destroyed) return; if (active && active.response.headersSent) { socket.destroy(); return; } socket.end('HTTP/1.1 408 Request Timeout\r\nConnection: close\r\n\r\n'); }
                 function checkTimers() {
                   if (terminal || socket.destroyed) { stopTimers(); return; }
                   if (active) fresh = false;
                   var phase = active ? (active.bodyDone ? 'run' : 'body') : pending.length ? 'head' : 'idle';
                   if (phase === 'head' || phase === 'body') {
                     if (reqStart === null) reqStart = Date.now();
                     if (phase !== timerPhase) {
                       waitTimer = stopTimer(waitTimer); timerPhase = phase;
                       var ms = (phase === 'head' ? Math.min(limit(server.headersTimeout), limit(server.requestTimeout)) : limit(server.requestTimeout)) - (Date.now() - reqStart);
                       if (ms < Infinity) waitTimer = setTimeout(expire, Math.max(ms, 0));
                     }
                   } else { waitTimer = stopTimer(waitTimer); timerPhase = null; reqStart = null; }
                   idleTimer = stopTimer(idleTimer);
                   if (phase === 'idle' && !fresh && server.keepAliveTimeout > 0) idleTimer = setTimeout(function() { idleTimer = null; if (!terminal && !active && !pending.length && !server.emit('timeout', socket)) socket.destroy(); }, server.keepAliveTimeout + 1000);
                 }
                 function updateGate() { if (typeof socket._setHttpReadPaused !== 'function') return; var state = active, request = state && state.request, response = state && state.response, terminalClose = Boolean(state && state.bodyDone && response.writableEnded && !response._keepAlive); socket._setHttpReadPaused(Boolean(request && (request._bodyBytes >= 16384 || request._blockedPipes() || (state.bodyDone && (request._bodyBytes || request._decoderTail || (!state.responseReusable && !terminalClose)))))); }
                 function fail(error, alreadyTerminal) {
                   if (terminal && !alreadyTerminal) return;
                   terminal = true;
                   var state = active; active = null; pending = Buffer.alloc(0);
                   var cleanupError; if (state) { if (!state.bodyDone) try { state.request._abortBody(); } catch (reason) { cleanupError = reason; } state.request._bodyResume = null; state.request._bodyReadGate = null; } updateGate();
                   var handled = false, thrown, hasThrown = false;
                   try { handled = server.emit('clientError', error, socket); }
                   catch (reason) { thrown = reason; hasThrown = true; }
                   if (!handled || hasThrown) try { socket.destroy(error); }
                   catch (reason) { if (!hasThrown) { thrown = reason; hasThrown = true; } }
                   if (cleanupError) throw cleanupError; if (hasThrown) throw thrown;
                 }
                 function waitForBody() { if (inputEnded) throw new Error('Parse Error: Premature end of request body'); }
                 function finishBody(state) {
                   if (state.bodyDone) return;
                   state.bodyDone = true; state.request.complete = true; state.request._finishBody(); updateGate();
                 }
                 function consume() {
                   if (terminal) return;
                   if (draining) { rerun = true; return; }
                   draining = true;
                   try {
                     while (!terminal) {
                       if (!active) {
                         if (!pending.length) return;
                         var marker = pending.indexOf(httpHeadEnd);
                         if (marker < 0) { if (inputEnded) throw new Error('Parse Error: Incomplete request headers'); return; }
                         var parsed = parseRequest(pending.subarray(0, marker + 4), socket), request = parsed.request;
                         var transferValue = request.headers['transfer-encoding'], transfer = transferValue ? String(transferValue).toLowerCase().split(',').map(function(value) { return value.trim(); }) : [''];
                         var connectionValue = request.headers.connection, connection = connectionValue ? String(connectionValue).toLowerCase().split(',').map(function(value) { return value.trim(); }) : [''];
                         var declared = request.headers['content-length'], mode = 'none', length = 0;
                         if (transfer[0] && declared !== undefined) throw new Error('Parse Error: Content-Length cannot be used with Transfer-Encoding');
                         if (transfer[0] && (transfer[transfer.length - 1] !== 'chunked' || transfer.slice(0, -1).some(function(value) { return value !== 'identity'; }))) throw new Error('Parse Error: Unsupported transfer encoding');
                         if (transfer[0]) mode = 'chunked';
                         else if (declared !== undefined) {
                           var token = String(declared).trim();
                           if (!/^[0-9]+$/.test(token)) throw new Error('Parse Error: Invalid content length');
                           length = Number(token);
                           if (!Number.isSafeInteger(length)) throw new Error('Parse Error: Invalid content length');
                           if (length) mode = 'length';
                         }
                         pending = pending.subarray(marker + 4);
                         if (request.headers.upgrade && connection.indexOf('upgrade') >= 0 && (server._shouldUpgrade ? server._shouldUpgrade(request) : server.listenerCount('upgrade') > 0)) {
                           terminal = true; request.complete = true;
                           var head = pending; pending = Buffer.alloc(0);
                           try { server.emit('upgrade', request, socket, head); }
                           catch (error) { fail(error, true); }
                           return;
                         }
                         var response = new ServerResponse(request);
                         let state = { request: request, response: response, mode: mode, remaining: length, chunkStage: 'size', chunkRemaining: 0, bodyDone: mode === 'none', responseReusable: false };
                         active = state; request._bodyReadGate = updateGate; request._bodyResume = consume;
                         if (state.bodyDone) request.complete = true;
                         response._reuse = function() { if (terminal || active !== state || state.responseReusable) return; state.responseReusable = true; queueMicrotask(consume); };
                         // A handler may block on a nested event loop (an awaited promise), which can deliver the body
                         // through `_bodyResume` -> `consume`; hold off the re-entrancy guard while user code runs.
                         draining = false;
                         try {
                           try {
                             if (request.headers.expect && String(request.headers.expect).toLowerCase() === '100-continue') {
                               if (server.listenerCount('checkContinue')) server.emit('checkContinue', request, response);
                               else { response.writeContinue(); server.emit('request', request, response); }
                             } else server.emit('request', request, response);
                           } catch (handlerError) { handlerThrew = { value: handlerError }; throw handlerError; }
                         } finally { draining = true; }
                         if (terminal || active !== state || socket.destroyed) return;
                         if (state.bodyDone) request._finishBody();
                       }
                       var current = active;
                       if (!current.bodyDone && current.mode === 'length') {
                         if (!pending.length) { waitForBody(); return; }
                         var count = Math.min(pending.length, current.remaining), accepted = current.request._queueBody(pending.subarray(0, count));
                         pending = pending.subarray(accepted); current.remaining -= accepted;
                         if (current.remaining === 0) finishBody(current);
                         if (!accepted) return;
                       } else if (!current.bodyDone && current.mode === 'chunked') {
                         if (current.chunkStage === 'size') {
                           var line = pending.indexOf(Buffer.from('\r\n'));
                           if (line < 0) { waitForBody(); return; }
                           var sizeToken = pending.subarray(0, line).toString().split(';')[0].trim();
                           if (!/^[0-9a-f]+$/i.test(sizeToken)) throw new Error('Parse Error: Invalid chunk size');
                           var size = parseInt(sizeToken, 16);
                           if (!Number.isSafeInteger(size)) throw new Error('Parse Error: Invalid chunk size');
                           pending = pending.subarray(line + 2); current.chunkRemaining = size;
                           current.chunkStage = size === 0 ? 'trailers' : 'data';
                         } else if (current.chunkStage === 'data') {
                           if (!pending.length) { waitForBody(); return; }
                           var amount = Math.min(pending.length, current.chunkRemaining), accepted = current.request._queueBody(pending.subarray(0, amount));
                           pending = pending.subarray(accepted); current.chunkRemaining -= accepted;
                           if (current.chunkRemaining === 0) current.chunkStage = 'dataCRLF';
                           if (!accepted) return;
                         } else if (current.chunkStage === 'dataCRLF') {
                           if (pending.length < 2) { waitForBody(); return; }
                           if (pending[0] !== 13 || pending[1] !== 10) throw new Error('Parse Error: Invalid chunk terminator');
                           pending = pending.subarray(2); current.chunkStage = 'size';
                         } else {
                           if (pending.length >= 2 && pending[0] === 13 && pending[1] === 10) pending = pending.subarray(2);
                           else {
                             var trailerEnd = pending.indexOf(Buffer.from('\r\n\r\n'));
                             if (trailerEnd < 0) { waitForBody(); return; }
                             pending.subarray(0, trailerEnd).toString().split('\r\n').forEach(function(line) { var colon = line.indexOf(':'); if (colon < 0) return; var name = line.slice(0, colon), value = line.slice(colon + 1).trim(), key = name.toLowerCase(); current.request.rawTrailers.push(name, value); current.request.trailers[key] = key in current.request.trailers ? current.request.trailers[key] + ', ' + value : value; });
                             pending = pending.subarray(trailerEnd + 4);
                           }
                           finishBody(current);
                         }
                       }
                       if (terminal || active !== current || socket.destroyed) return;
                       if (!current.bodyDone) continue;
                       if (inputEnded && !pending.length && !current.request._bodyBytes && !current.request._decoderTail && !current.request._blockedPipes() && !current.response.writableEnded) current.response._keepAlive = false;
                       if (!current.responseReusable || current.request._bodyBytes || current.request._decoderTail || current.request._blockedPipes()) return;
                       current.request._bodyReadGate = null; current.request._bodyResume = null;
                       active = null;
                     }
                   } catch (error) { if (terminal) throw error; if (handlerThrew) { handlerThrew = null; throw error; } fail(error); }
                   finally { draining = false; checkTimers(); if (socketClosed && active && active.bodyDone && !active.request._bodyBytes && !active.request._decoderTail) { active.request._bodyResume = null; active.request._bodyReadGate = null; active = null; pending = Buffer.alloc(0); terminal = true; } updateGate(); if (inputEnded && !terminal && !active && !pending.length && socket.writable && !socket.destroyed) socket.end(); if (server._closing && !terminal && !active && !pending.length && socket.writable && !socket.destroyed) socket.end(); if (rerun && !terminal) { rerun = false; queueMicrotask(consume); } }
                 }
                 socket.on('data', function(chunk) { if (terminal) return; var state = active; if (state && state.bodyDone && state.response.writableEnded && !state.response._keepAlive) return; pending = Buffer.concat([pending, Buffer.from(chunk)]); consume(); });
                 socket.on('error', function onSocketError(error) { socket.removeListener('error', onSocketError); if (!socket.listenerCount('error')) socket.on('error', function() {}); fail(error); });
                 socket.on('end', function() { if (terminal) return; inputEnded = true; consume(); });
                 socket.on('close', function() { stopTimers(); if (terminal) return; socketClosed = true; if (inputEnded && active && !active.bodyDone && active.request._bodyBytes >= 16384 && pending.length) return; terminal = true; var gone = active; if (gone && !gone.bodyDone) gone.request._abortBody(); active = null; pending = Buffer.alloc(0); if (gone && gone.response) gone.response._emitClose(); });
                 checkTimers();
               };
               this._net = transport.createServer(Object.assign({}, options, { allowHalfOpen: true }), accept);
               this._net.on('listening', function() { server.listening = true; server.emit('listening'); });
               this._net.on('close', function() { server.listening = false; server.emit('close'); });
               this._net.on('error', function(error) { server.emit('error', error); });
               this._net.on('connection', function(socket) { server.emit('connection', socket); });
               this._net.on('secureConnection', function(socket) { server.emit('secureConnection', socket); });
               if (typeof listener === 'function') this.on('request', listener);
             }
             Server.prototype = Object.create(EventEmitter.prototype); Server.prototype.constructor = Server; Server.prototype.listen = function() { this._net.listen.apply(this._net, arguments); return this; }; Server.prototype.close = function(callback) { this._closing = true; this.listening = false; this._net.close(callback); this.closeIdleConnections(); return this; }; Server.prototype.address = function() { return this._net.address(); }; Server.prototype.getConnections = function(callback) { return this._net.getConnections(callback); }; Server.prototype.setTimeout = function(milliseconds, callback) { this.timeout = Number(milliseconds); if (typeof callback === 'function') this.on('timeout', callback); return this; }; Server.prototype.closeAllConnections = function() { for (var socket of Array.from(this._sockets || [])) socket.destroy(); }; Server.prototype.closeIdleConnections = function() { for (var socket of Array.from(this._sockets || [])) if (socket._httpIdle && socket._httpIdle()) socket.destroy(); }; Server.prototype.ref = function() { this._net.ref(); return this; }; Server.prototype.unref = function() { this._net.unref(); return this; }; function createServer(options, listener) { return new Server(options, listener); }
             var METHODS = ['ACL','BIND','CHECKOUT','CONNECT','COPY','DELETE','GET','HEAD','LINK','LOCK','M-SEARCH','MERGE','MKACTIVITY','MKCALENDAR','MKCOL','MOVE','NOTIFY','OPTIONS','PATCH','POST','PROPFIND','PROPPATCH','PURGE','PUT','QUERY','REBIND','REPORT','SEARCH','SOURCE','SUBSCRIBE','TRACE','UNBIND','UNLINK','UNLOCK','UNSUBSCRIBE']; var STATUS_CODES = { 100: 'Continue', 101: 'Switching Protocols', 102: 'Processing', 103: 'Early Hints', 200: 'OK', 201: 'Created', 202: 'Accepted', 203: 'Non-Authoritative Information', 204: 'No Content', 205: 'Reset Content', 206: 'Partial Content', 207: 'Multi-Status', 208: 'Already Reported', 226: 'IM Used', 300: 'Multiple Choices', 301: 'Moved Permanently', 302: 'Found', 303: 'See Other', 304: 'Not Modified', 305: 'Use Proxy', 307: 'Temporary Redirect', 308: 'Permanent Redirect', 400: 'Bad Request', 401: 'Unauthorized', 402: 'Payment Required', 403: 'Forbidden', 404: 'Not Found', 405: 'Method Not Allowed', 406: 'Not Acceptable', 407: 'Proxy Authentication Required', 408: 'Request Timeout', 409: 'Conflict', 410: 'Gone', 411: 'Length Required', 412: 'Precondition Failed', 413: 'Payload Too Large', 414: 'URI Too Long', 415: 'Unsupported Media Type', 416: 'Range Not Satisfiable', 417: 'Expectation Failed', 418: 'I\'m a Teapot', 421: 'Misdirected Request', 422: 'Unprocessable Entity', 423: 'Locked', 424: 'Failed Dependency', 425: 'Too Early', 426: 'Upgrade Required', 428: 'Precondition Required', 429: 'Too Many Requests', 431: 'Request Header Fields Too Large', 451: 'Unavailable For Legal Reasons', 500: 'Internal Server Error', 501: 'Not Implemented', 502: 'Bad Gateway', 503: 'Service Unavailable', 504: 'Gateway Timeout', 505: 'HTTP Version Not Supported', 506: 'Variant Also Negotiates', 507: 'Insufficient Storage', 508: 'Loop Detected', 509: 'Bandwidth Limit Exceeded', 510: 'Not Extended', 511: 'Network Authentication Required' };
             function Agent(options) { var transport = arguments[1], protocol = arguments[2]; if (!(this instanceof Agent)) return new Agent(options, transport, protocol); EventEmitter.call(this); options = Object.assign({}, options); if (options.maxTotalSockets !== undefined) { if (typeof options.maxTotalSockets !== 'number') throw argTypeError('maxTotalSockets', 'of type number', options.maxTotalSockets); if (!(options.maxTotalSockets >= 1)) throw codedError(RangeError, 'ERR_OUT_OF_RANGE', 'The value of "maxTotalSockets" is out of range. It must be >= 1. Received ' + options.maxTotalSockets); } if (options.scheduling !== undefined && options.scheduling !== 'fifo' && options.scheduling !== 'lifo') throw codedError(TypeError, 'ERR_INVALID_ARG_VALUE', "The argument 'scheduling' must be one of: 'fifo', 'lifo'. Received " + (typeof options.scheduling === 'string' ? "'" + options.scheduling + "'" : String(options.scheduling))); this.scheduling = options.scheduling || 'lifo'; this.options = Object.assign({}, options); this.keepAlive = Boolean(options.keepAlive); this.agentKeepAliveTimeoutBuffer = typeof options.agentKeepAliveTimeoutBuffer === 'number' && options.agentKeepAliveTimeoutBuffer >= 0 && Number.isFinite(options.agentKeepAliveTimeoutBuffer) ? options.agentKeepAliveTimeoutBuffer : 1000; this.keepAliveMsecs = options.keepAliveMsecs === undefined ? 1000 : Number(options.keepAliveMsecs); this.maxSockets = Number(options.maxSockets) || Infinity; this.maxFreeSockets = Number(options.maxFreeSockets) || 256; this.maxTotalSockets = options.maxTotalSockets === undefined ? Infinity : Number(options.maxTotalSockets); this.totalSocketCount = 0; this.requests = Object.create(null); this.sockets = Object.create(null); this.freeSockets = Object.create(null); this.protocol = protocol || 'http:'; this.defaultPort = this.protocol === 'https:' ? 443 : 80; this._transport = transport || net; var hide = function(object, key, value) { if (object[key] === undefined) Object.defineProperty(object, key, { value: value, writable: true, configurable: true, enumerable: false }); }; hide(this.options, 'scheduling', 'lifo'); hide(this.options, 'noDelay', true); hide(this.options, 'path', null); if (this.protocol === 'https:') { hide(this.options, 'defaultPort', 443); hide(this.options, 'protocol', 'https:'); } this.scheduling = this.options.scheduling; this.on('free', agentOnFree); }
             Agent.prototype = Object.create(EventEmitter.prototype); Agent.prototype.constructor = Agent; Agent.prototype.getName = function(options) { options = options || {}; var name = options.host || 'localhost'; name += ':'; if (options.port) name += options.port; name += ':'; if (options.localAddress) name += options.localAddress; if (options.family === 4 || options.family === 6) name += ':' + options.family; if (options.socketPath) name += ':' + options.socketPath; return name; };
             // The pool is Node's lib/_http_agent.js: a released socket emits 'free', the agent hands it to a queued request
             // or parks it, and only the socket's 'close'/'agentRemove' take it out of the books.
             Agent.prototype.createConnection = function(options, callback) { var transport = options._transport || this._transport, socket = transport.createConnection ? transport.createConnection(options) : transport.connect(options); if (typeof callback === 'function') socket.once(this.protocol === 'https:' ? 'secureConnect' : 'connect', function() { callback(null, socket); }); return socket; };
             Agent.prototype.createSocket = function(req, options, callback) {
               var agent = this; options = Object.assign({}, options, this.options); if (options.socketPath) options.path = options.socketPath;
               var timeout = (req._options ? req._options.timeout : req.timeout) || this.options.timeout; if (timeout) options.timeout = timeout;
               var name = this.getName(options), settled = false, oncreate = function(error, socket) {
                 if (settled) return; settled = true;
                 if (error) { callback(error); return; }
                 (agent.sockets[name] || (agent.sockets[name] = [])).push(socket); agent.totalSocketCount++;
                 if (timeout && typeof socket.setTimeout === 'function') socket.setTimeout(timeout);
                 installAgentListeners(agent, socket, options); callback(null, socket);
               };
               if (this.keepAlive) { options.keepAlive = true; options.keepAliveInitialDelay = this.keepAliveMsecs; }
               var created = this.createConnection(options, oncreate);
               if (created) oncreate(null, created);
             };
             function installAgentListeners(agent, socket, options) {
               function onFree() { agent.emit('free', socket, options); }
               function onClose() { agent.totalSocketCount--; agent.removeSocket(socket, options); }
               function onTimeout() { var free = agent.freeSockets; if (Object.keys(free).some(function(name) { return free[name].indexOf(socket) >= 0; })) socket.destroy(); }
               function onRemove() { onClose(); socket.removeListener('close', onClose); socket.removeListener('free', onFree); socket.removeListener('timeout', onTimeout); socket.removeListener('agentRemove', onRemove); }
               socket.on('free', onFree); socket.on('close', onClose); socket.on('timeout', onTimeout); socket.on('agentRemove', onRemove);
             }
             function setRequestSocket(agent, req, socket) { req.onSocket(socket); var own = req._options ? req._options.timeout : undefined; if (own !== undefined && own !== (agent.options.timeout || 0) && typeof socket.setTimeout === 'function') socket.setTimeout(own); }
             function freeSocketError() { this.destroy(); this.emit('agentRemove'); }
             // data on an idle socket would be parsed as the next request's response: destroy it instead (no public listener)
             function installFreeSocketGuard(socket) {
               if (socket.readableLength > 0) { socket.destroy(); return; }
               if (typeof socket.push !== 'function') return;
               var guard = function(chunk, encoding) { if (chunk === null) return Object.getPrototypeOf(this).push.call(this, chunk, encoding); this.destroy(); return false; };
               Object.defineProperty(socket, '_httpGuard', { value: guard, writable: true, configurable: true }); Object.defineProperty(socket, 'push', { value: guard, writable: true, configurable: true });
             }
             function agentOnFree(socket, options) {
               var name = this.getName(options);
               if (!socket.writable) { socket.destroy(); return; }
               var requests = this.requests[name];
               if (requests && requests.length) { var next = requests.shift(); if (!requests.length) delete this.requests[name]; setRequestSocket(this, next, socket); return; }
               var request = socket._httpMessage;
               if (!request || !request.shouldKeepAlive || !this.keepAlive) { socket.destroy(); return; }
               var free = this.freeSockets[name] || [], count = free.length + (this.sockets[name] || []).length;
               if (this.totalSocketCount > this.maxTotalSockets || count > this.maxSockets || free.length >= this.maxFreeSockets || !this.keepSocketAlive(socket)) { socket.destroy(); return; }
               this.freeSockets[name] = free; socket._httpMessage = null; this.removeSocket(socket, options);
               socket.once('error', freeSocketError); installFreeSocketGuard(socket); free.push(socket);
             }
             Agent.prototype.addRequest = function(req, options, port, localAddress) {
               if (typeof options === 'string') options = { host: options, port: port, localAddress: localAddress };
               options = Object.assign({}, options, this.options); if (options.socketPath) options.path = options.socketPath;
               var agent = this, name = this.getName(options), free = this.freeSockets[name], socket;
               if (!this.sockets[name]) this.sockets[name] = [];
               if (free) { while (free.length && free[0].destroyed) free.shift(); socket = this.scheduling === 'fifo' ? free.shift() : free.pop(); if (!free.length) delete this.freeSockets[name]; }
               if (socket) { this.reuseSocket(socket, req); setRequestSocket(this, req, socket); this.sockets[name].push(socket); }
               else if ((free ? free.length : 0) + this.sockets[name].length < this.maxSockets && this.totalSocketCount < this.maxTotalSockets) this.createSocket(req, options, function(error, created) { if (error) req.onSocket(undefined, error); else setRequestSocket(agent, req, created); });
               else { req._requestOptions = options; (this.requests[name] || (this.requests[name] = [])).push(req); }
             };
             Agent.prototype.removeSocket = function(socket, options) {
               var name = this.getName(options), sets = socket.writable ? [this.sockets] : [this.sockets, this.freeSockets];
               for (var set of sets) { var list = set[name], index = list ? list.indexOf(socket) : -1; if (index >= 0) { list.splice(index, 1); if (!list.length) delete set[name]; } }
               var request = this.requests[name] && this.requests[name][0];
               if (!request) for (var other of Object.keys(this.requests)) { if (!(this.sockets[other] && this.sockets[other].length)) { request = this.requests[other][0]; options = request && request._requestOptions; } break; }
               if (request && options) { request._requestOptions = undefined; this.createSocket(request, options, function(error, created) { if (error) request.onSocket(null, error); else created.emit('free'); }); }
             };
             Agent.prototype.keepSocketAlive = function(socket) {
               socket.setKeepAlive(true, this.keepAliveMsecs); socket.unref();
               var timeout = this.options.timeout || 0, request = socket._httpMessage, hint = request && request.res && /^timeout=(\d+)/.exec(request.res.headers['keep-alive'] || '');
               if (hint) { var announced = Math.max(0, parseInt(hint[1], 10) * 1000 - this.agentKeepAliveTimeoutBuffer); if (!announced) return false; if (announced < timeout) timeout = announced; }
               if ((socket.timeout || 0) !== timeout) socket.setTimeout(timeout);
               return true;
             };
             Agent.prototype.reuseSocket = function(socket, req) { socket.removeListener('error', freeSocketError); if (socket._httpGuard && socket.push === socket._httpGuard) delete socket.push; req.reusedSocket = true; socket.ref(); };
             Agent.prototype.destroy = function() { for (var set of [this.freeSockets, this.sockets]) for (var name of Object.keys(set)) for (var socket of set[name].slice()) socket.destroy(); };
             var globalAgent = new Agent({ keepAlive: true }, net, 'http:'); Object.defineProperty(globalAgent.options, 'timeout', { value: 5000, writable: true, configurable: true, enumerable: false }); function setMaxIdleHTTPParsers() {}
             function createSecureModule(tls) { function SecureAgent(options) { Agent.call(this, options, tls, 'https:'); this.maxCachedSessions = options && options.maxCachedSessions !== undefined ? options.maxCachedSessions : 100; } SecureAgent.prototype = Object.create(Agent.prototype); SecureAgent.prototype.constructor = SecureAgent; var secureGlobalAgent = new SecureAgent({ keepAlive: true }); Object.defineProperty(secureGlobalAgent.options, 'timeout', { value: 5000, writable: true, configurable: true, enumerable: false }); function secureOptions(options) { return Object.assign({}, options || {}, { _transport: tls, _defaultProtocol: 'https:', _globalAgent: secureGlobalAgent }); } function secureRequest(input, options, callback) { if (typeof options === 'function') { callback = options; options = undefined; } return new ClientRequest(input, secureOptions(options), callback); } function secureGet(input, options, callback) { var result = secureRequest(input, options, callback); result.end(); return result; } function secureCreateServer(options, listener) { if (typeof options === 'function') { listener = options; options = {}; } return new Server(Object.assign({}, options || {}, { _transport: tls }), listener); } return { request: secureRequest, get: secureGet, createServer: secureCreateServer, ClientRequest: ClientRequest, IncomingMessage: IncomingMessage, OutgoingMessage: OutgoingMessage, ServerResponse: ServerResponse, Server: Server, METHODS: METHODS, STATUS_CODES: STATUS_CODES, maxHeaderSize: 16384, globalAgent: secureGlobalAgent, Agent: SecureAgent, validateHeaderName: validateHeaderName, validateHeaderValue: validateHeaderValue, setMaxIdleHTTPParsers: setMaxIdleHTTPParsers }; }
             var headerDeprecations = {}; function headerDeprecation(name) { if (headerDeprecations[name]) return; headerDeprecations[name] = true; process.emitWarning('OutgoingMessage.prototype.' + name + ' is deprecated', 'DeprecationWarning', 'DEP0066'); }
             [OutgoingMessage, ClientRequest, ServerResponse].forEach(function(constructor) { Object.defineProperty(constructor.prototype, '_headers', { configurable: true, enumerable: false, get: function() { headerDeprecation('_headers'); return this.getHeaders(); }, set: function(value) { headerDeprecation('_headers'); if (value === null || value === undefined) { this._hdrMap = Object.create(null); this._hdrNames = Object.create(null); } else if (typeof value === 'object') { this._hdrMap = Object.create(null); this._hdrNames = Object.create(null); Object.keys(value).forEach(function(name) { this._hdrMap[name.toLowerCase()] = value[name]; this._hdrNames[name.toLowerCase()] = name; }, this); } } }); Object.defineProperty(constructor.prototype, '_headerNames', { configurable: true, enumerable: false, get: function() { headerDeprecation('_headerNames'); var names = Object.create(null); for (var key of Object.keys(this._hdrNames)) names[key] = this._hdrNames[key]; return names; }, set: function(value) { headerDeprecation('_headerNames'); if (typeof value === 'object' && value !== null) Object.keys(value).forEach(function(key) { if (this._hdrNames[key] !== undefined) this._hdrNames[key] = value[key]; }, this); } }); });
             module.exports = { request: request, get: get, createServer: createServer, ClientRequest: ClientRequest, IncomingMessage: IncomingMessage, OutgoingMessage: OutgoingMessage, ServerResponse: ServerResponse, Server: Server, Agent: Agent, METHODS: METHODS, STATUS_CODES: STATUS_CODES, maxHeaderSize: 16384, globalAgent: globalAgent, validateHeaderName: validateHeaderName, validateHeaderValue: validateHeaderValue, setMaxIdleHTTPParsers: setMaxIdleHTTPParsers, __createSecureModule: createSecureModule }; module.exports.default = module.exports; module.exports.__esModule = true;
"#,
        ),
        _ => None,
    }
}
