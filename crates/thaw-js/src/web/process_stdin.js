// process.stdin for the main realm. Rust reads the terminal on a reader
// thread (sysio.rs) and the event loop hands each batch to globalThis.__thaw_stdin_dispatch.
(function () {
  const stdinListeners = new Map();
  let stdinEncoding, stdinDecoder;
  let stdinStarted = false;
  let stdinPaused = false;
  let stdinPending = [];
  // User code may replace `JSON.parse`; the event-loop dispatch must not depend on it.
  const intrinsicJsonParse = JSON.parse;
  const drainStdin = () => {
    if (stdinPaused) return;
    while (stdinPending.length && !stdinPaused) {
      const event = stdinPending.shift();
      if (event.type === 'data') {
        const value = Buffer.from(event.value, 'hex');
        // a character may be split between two reads: the decoder keeps its first bytes for the next one
        const chunk = stdinDecoder ? stdinDecoder.decode(value, { stream: true }) : stdinEncoding ? value.toString(stdinEncoding) : value;
        if (chunk.length) emitData(chunk);
      } else {
        // as Node's StringDecoder, an odd last byte of utf16le is dropped
        const rest = stdinDecoder && stdinDecoder.encoding === 'utf-8' ? stdinDecoder.decode() : '';
        if (rest) emitData(rest);
        for (const listener of (stdinListeners.get('end') || []).slice()) listener();
      }
    }
  };
  const emitData = chunk => {
    for (const listener of (stdinListeners.get('data') || []).slice()) listener(chunk);
  };
  const startStdin = () => {
    if (stdinStarted) return;
    stdinStarted = true;
    globalThis.__thaw_process_start_stdin();
  };
  const stdin = {
    fd: 0,
    isTTY: globalThis.__thaw_process_is_tty(0) ? true : undefined,
    // ponytail: only utf8 and utf16le carry split characters; base64 would need its own carry
    setEncoding(encoding) {
      stdinEncoding = String(encoding);
      const name = stdinEncoding.toLowerCase().replace('-', '');
      const label = name === 'utf8' ? 'utf-8' : name === 'utf16le' || name === 'ucs2' ? 'utf-16le' : undefined;
      stdinDecoder = label && new TextDecoder(label, { ignoreBOM: true });
      return this;
    },
    on(name, listener) {
      const key = String(name), listeners = stdinListeners.get(key) || [];
      listeners.push(listener);
      stdinListeners.set(key, listeners);
      if (key === 'data' || key === 'end') startStdin();
      return this;
    },
    once(name, listener) {
      const wrapped = value => { this.off(name, wrapped); listener(value); };
      wrapped.listener = listener;
      return this.on(name, wrapped);
    },
    off(name, listener) {
      const key = String(name), listeners = stdinListeners.get(key) || [];
      stdinListeners.set(key, listeners.filter(entry => entry !== listener && entry.listener !== listener));
      return this;
    },
    removeListener(name, listener) { return this.off(name, listener); },
    // Node never ends process.stdout / process.stderr when a source ends.
    pipe(destination, options) {
      this.on('data', chunk => { destination.write(chunk); });
      const keepOpen = destination === process.stdout || destination === process.stderr;
      if (!keepOpen && !(options && options.end === false)) this.on('end', () => { destination.end(); });
      if (typeof destination.emit === 'function') destination.emit('pipe', this);
      return destination;
    },
    resume() { stdinPaused = false; startStdin(); process.nextTick(drainStdin); return this; },
    pause() { stdinPaused = true; return this; },
    [Symbol.asyncIterator]() {
      const queue = [];
      let finished = false, wake = null;
      const poke = () => { const w = wake; wake = null; if (w) w(); };
      const onData = chunk => { queue.push(chunk); poke(); };
      const onEnd = () => { finished = true; poke(); };
      const stop = () => { finished = true; this.off('data', onData); this.off('end', onEnd); };
      this.on('data', onData);
      this.on('end', onEnd);
      return {
        async next() {
          while (!queue.length && !finished) await new Promise(resolve => { wake = resolve; });
          if (queue.length) return { value: queue.shift(), done: false };
          stop();
          return { value: undefined, done: true };
        },
        async return() { stop(); queue.length = 0; return { value: undefined, done: true }; },
        [Symbol.asyncIterator]() { return this; }
      };
    },
    ref() { globalThis.__thaw_process_set_stdin_ref(true); return this; },
    unref() { globalThis.__thaw_process_set_stdin_ref(false); return this; }
  };
  if (stdin.isTTY) {
    stdin.isRaw = false;
    stdin.setRawMode = enabled => {
      const raw = Boolean(enabled);
      if (!globalThis.__thaw_process_set_raw_mode(raw)) throw new Error('failed to set stdin raw mode');
      stdin.isRaw = raw;
      return stdin;
    };
  }
  globalThis.__thaw_stdin_dispatch = events => {
    stdinPending.push(...intrinsicJsonParse(events));
    drainStdin();
  };
  // Node: a getter with no setter (process.stdin = x is ignored in sloppy code)
  Object.defineProperty(process, 'stdin', { get: () => stdin, enumerable: true, configurable: true });
})();
