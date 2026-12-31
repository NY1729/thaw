// What thaw-js's `structuredClone` section (extras.rs) and messaging.js expect around them.
function def(o, name, value) { Object.defineProperty(o, name, { value, writable: true, enumerable: false, configurable: true }); }
var detGet = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, 'detached').get;
// no workers here: ports never cross a thread, and a SharedArrayBuffer stays in its realm
globalThis.__thaw_port_live = () => {};
globalThis.__thaw_sab_export = globalThis.__thaw_sab_import = v => v;
// ponytail: V8 does not tell whether a view tracks its buffer's length; one that ends where the buffer does is taken to
globalThis.__thaw_ta_track = v => v.byteOffset + v.byteLength === v.buffer.byteLength;
