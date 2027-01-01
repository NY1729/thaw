// V8 leaves the streaming entry points to the embedder: as Node's, over this realm's `Response`.
(function () {
  const { compile, instantiate } = WebAssembly;
  const fail = (code, message) => { throw Object.assign(new TypeError(message), { code }); };
  const bytes = (source) => Promise.resolve(source).then((response) => {
    if (!(response instanceof Response)) {
      fail('ERR_INVALID_ARG_TYPE', `The "source" argument must be an instance of Response or an Promise resolving to Response. Received type ${typeof response} (${String(response)})`);
    }
    const type = response.headers.get('content-type');
    if (type !== 'application/wasm') fail('ERR_WEBASSEMBLY_RESPONSE', `WebAssembly response has unsupported MIME type '${type}'`);
    if (!response.ok) fail('ERR_WEBASSEMBLY_RESPONSE', `WebAssembly response has status code ${response.status}`);
    if (response.bodyUsed) fail('ERR_WEBASSEMBLY_RESPONSE', 'WebAssembly response body has already been used');
    return response.arrayBuffer();
  });
  Object.assign(WebAssembly, {
    compileStreaming(source) { return bytes(source).then((b) => compile(b)); },
    instantiateStreaming(source) {
      const imports = arguments[1];
      return bytes(source).then((b) => instantiate(b, imports));
    },
  });
})();
