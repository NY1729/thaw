import { createServer, request } from "http";
import querystring from "querystring";
import { createHash, randomUUID } from "node:crypto";
import dgram from "node:dgram";
import vm from "node:vm";
import { Resolver } from "node:dns";
import * as osNamespace from "node:os";
import { createServer as createTlsServer, request as tlsRequest } from "node:https";
import { readFileSync, unlinkSync } from "node:fs";
import { gzipSync } from "node:zlib";
import { AsyncLocalStorage, createHook } from "node:async_hooks";
import { createServer as createNetServer, connect } from "node:net";
import * as asyncHooks from "node:async_hooks";
import v8 from "node:v8";
import { createServer as createHttp2Server, connect as connectHttp2 } from "node:http2";
import { performance as hooksPerformance, createHistogram } from "node:perf_hooks";
import { Worker, MessageChannel } from "node:worker_threads";
// `thaw build --engine=v8` smoke program (CI job `thaw-v8`): the output must equal smoke.expected.
loadScript(`
  globalThis.greet = (name, extra) => ({ message: "hello " + name, total: extra.items.reduce((a, b) => a + b, 0) });
  globalThis.os = () => { const os = JSON.parse(__thaw_os_identity()); return os.platform + "," + (JSON.parse(__thaw_os_info()).totalmem > 0); };
  globalThis.engine = () => typeof process + "," + typeof Atomics;
  globalThis.fail = () => { throw new TypeError("boom"); };
`);
console.log(JSON.stringify(callDynamic("greet", JSON.parse('["v8", {"items": [1, 2, 3]}]'))));
console.log(JSON.stringify(callDynamic("Math.max", JSON.parse("[4, 9, 2]"))));
console.log(JSON.stringify(callDynamic("eval", JSON.parse('["[1, 2].map(x => x * 2)"]'))));
console.log(JSON.stringify(callDynamic("engine", JSON.parse("[]"))));
console.log(JSON.stringify(callDynamic("os", JSON.parse("[]"))));
try {
  callDynamic("fail", JSON.parse("[]"));
} catch (error) {
  console.log(error.name + ": " + error.message);
}
// values held by handle: calls, properties, iteration
loadScript(`
  globalThis.bag = { n: 1, items: new Set([1, 2]) };
  globalThis.show = (value) => Object.keys(value).join();
  globalThis.make = () => ({ name: "made" });
`);
const bag = getDynamicValue("bag");
console.log(JSON.stringify(callDynamicValueWithValue(getDynamicValue("show"), bag)));
console.log(String(bag), Reflect.has(bag, "n"), Reflect.has(bag, "missing"));
bag.n = 5;
console.log(Number(bag.n));
for (const item of bag.items) console.log(Number(item));
console.log(JSON.stringify(callDynamicValue(getDynamicValue("make"), JSON.parse("[]"))));
// what a compiled callback throws reaches the script as itself
loadScript(`globalThis.thrown = (f) => { try { f(); } catch (e) { return typeof e + " " + (e?.message ?? e); } };`);
const throws: any = getDynamicValue("thrown");
console.log(String(throws(() => { throw new RangeError("native"); })));
console.log(String(throws(() => { throw 7; })));
// errors keep their identity and properties across the boundary
loadScript(`
  globalThis.kept = [];
  globalThis.keep = (e) => { globalThis.kept.push(e); return globalThis.kept[0] === e; };
  globalThis.give = (f) => f(Object.assign(new Error("given"), { code: "E_GIVEN" }));
  globalThis.codeOf = (f) => { try { f(); } catch (e) { return String(e.code); } };
`);
const own = new Error("mine");
const keep: any = getDynamicValue("keep");
console.log(Boolean(keep(own)), Boolean(keep(own)));
const codeOf: any = getDynamicValue("codeOf");
const give: any = getDynamicValue("give");
give((err: any) => { console.log(String(codeOf(() => { throw err; }))); });
// a native error a script rethrows from a method call is still that error; a flagged one prints its code
loadScript(`globalThis.rethrower = { run(e) { throw e; } }; globalThis.flagged = () => { const e = new TypeError("bad"); __thaw_node_code(e, "ERR_X"); return String(e); };`);
const rethrower: any = getDynamicValue("rethrower");
const sameAs: any = getDynamicValue("Object.is");
try { rethrower.run(own); } catch (e) { console.log(Boolean(sameAs(e, own))); }
console.log(String(callDynamic("flagged", JSON.parse("[]"))));
// a class instance with `toJSON` stays itself inside an array
loadScript(`globalThis.listed = () => [new URL("file:///a")]; globalThis.isUrl = (list) => list[0] instanceof URL;`);
const urls: any = callDynamic("listed", JSON.parse("[]"));
const isUrl: any = getDynamicValue("isUrl");
console.log(Boolean(isUrl(urls)));
console.log(Number(new Uint8Array(new SharedArrayBuffer(3)).buffer.byteLength), Buffer.from(new Uint8Array(new SharedArrayBuffer(3)).buffer).length);
process.once("beforeExit", () => console.log("beforeExit"));
// ticks queued by a call wait for the main module to finish
loadScript(`globalThis.later = () => { process.nextTick(() => console.log("tick")); };`);
callDynamic("later", JSON.parse("[]"));
console.log("main");
// the host emits `exit` when the loop ends
process.on('exit', (code) => console.log("exit " + code));
// a compiled class extending a script class: the base calls its override, and iterators over native values work
loadScript(`globalThis.Base = class { constructor(n) { this.n = n; } run() { return this.hello(); } };`);
const Base: any = getDynamicValue("Base");
class Child extends Base {
  constructor() { super(5); }
  hello(): string { return "child " + Number(this.n); }
}
console.log(String(new Child().run()));
for (const byte of Buffer.from([7]).values()) console.log(Number(byte));
// a native `http` server answers a script client
const server = createServer((req, res) => res.end());
server.on("connect", (req, socket) => {
  console.log("server connect " + req.url);
  socket.end("HTTP/1.1 200 ok\r\n\r\n");
});
server.listen(0, () => {
  const req = request({ port: server.address().port, method: "CONNECT", path: "a:1" });
  req.on("connect", (res, socket) => {
    console.log("client connect " + res.statusCode);
    socket.destroy();
    server.close();
    // a server held as `any` still takes `listen`'s callback
    const held: any = createServer((q, r) => r.end());
    const listening: any = () => { console.log("held listening"); held.close(); resolveOverUdp(); };
    held.listen(0, listening);
  });
  req.end();
});
// node:dgram and node:dns queries: a UDP name server on loopback answers one A query
function resolveOverUdp() {
  const nameServer = dgram.createSocket("udp4");
  nameServer.on("message", (query: any, peer: any) => {
    const header = Buffer.from([0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
    const answer = Buffer.from([0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 7]);
    nameServer.send(Buffer.concat([query.subarray(0, 2), header, query.subarray(12), answer]), peer.port, peer.address);
  });
  nameServer.bind(0, "127.0.0.1", () => {
    const resolver = new Resolver();
    resolver.setServers(["127.0.0.1:" + nameServer.address().port]);
    resolver.resolve4("thaw.test", (error: any, addresses: any) => {
      console.log("resolve4 " + String(addresses));
      nameServer.close();
      fetchOverHttp();
    });
  });
}
// the script realm's `fetch` over node:http and node:https, trusted by the repository's certificates (run from
// its root)
const pem = (name: string) => readFileSync("crates/thaw-js/tests/fixtures/tls/" + name + ".pem", "utf8");
loadScript(`globalThis.realmFetch = async (base, secureBase, ca) => {
  const posted = await fetch(base + "/", { method: "POST", body: "hi" });
  const moved = await fetch(base + "/moved");
  const lines = [
    [posted.status, posted.headers.get("x-a"), await posted.text()].join(" "),
    [moved.status, moved.redirected, await moved.text()].join(" "),
    // a certificate no default root signed is refused
    await fetch(secureBase + "/").catch((e) => e.message),
  ];
  // \`fetch\` takes no CA: hand it to the transport
  const load = globalThis.__thaw_fetch_transport;
  globalThis.__thaw_fetch_transport = (name) => {
    const client = load(name);
    return { request: (url, options, done) => client.request(url, { ...options, ca }, done) };
  };
  const trusted = await fetch(secureBase + "/fetch");
  globalThis.__thaw_fetch_transport = load;
  lines.push(trusted.status + " " + await trusted.text());
  return lines.join("; ");
};`);
function fetchOverHttp() {
  const web = createServer((req, res) => {
    if (req.url === "/moved") {
      res.writeHead(302, { location: "/packed" });
      res.end();
    } else if (req.url === "/packed") {
      res.writeHead(200, { "content-encoding": "gzip" });
      res.end(gzipSync("unpacked"));
    } else {
      let body = "";
      req.on("data", (chunk) => { body += chunk; });
      req.on("end", () => { res.writeHead(201, { "x-a": "b" }); res.end(req.method + " " + body); });
    }
  });
  const secure = createTlsServer({ cert: pem("cert"), key: pem("key") }, (req, res) => res.end("secret " + req.url));
  web.listen(0, () => {
    secure.listen(0, () => {
      const port = secure.address().port;
      tlsRequest({ host: "localhost", port, path: "/request", ca: pem("ca") }, (res) => {
        let body = "";
        res.on("data", (chunk) => { body += chunk; });
        res.on("end", async () => {
          console.log(res.statusCode, body);
          const realm: any = getDynamicValue("realmFetch");
          const base = "http://127.0.0.1:" + web.address().port;
          console.log(String(await realm(base, "https://localhost:" + port, pem("ca"))));
          // compiled code's own `fetch`
          const packed = await fetch(base + "/moved");
          console.log(packed.status, await packed.text());
          web.close();
          secure.close();
          runWorker();
        });
      }).end();
    });
  });
}
// node:worker_threads: an eval worker on its own isolate shares memory, takes a port and is terminated
function runWorker() {
  const shared = new SharedArrayBuffer(8);
  const channel = new MessageChannel();
  const worker = new Worker(`
    const { parentPort, workerData } = require('node:worker_threads');
    Atomics.store(new Int32Array(workerData.shared), 0, 42);
    console.log('in worker', require('node:path').join('a', 'b'));
    workerData.port.postMessage('via port');
    parentPort.on('message', () => {});
  `, { eval: true, stdout: true, workerData: { shared, port: channel.port2 }, transferList: [channel.port2] });
  let captured = "";
  worker.stdout.on("data", (chunk) => { captured += String(chunk); });
  channel.port1.on("message", async (message) => {
    const code = await worker.terminate();
    console.log(String(message), Atomics.load(new Int32Array(shared), 0), String(code), captured.trim());
    channel.port1.close();
  });
}
// sockets: a server and a client in one program, served by the event loop
loadScript(`
  globalThis.echo = () => {
    const port = __thaw_net_listen("127.0.0.1", 0).split(":")[2];
    const listener = 1, client = Number(__thaw_net_connect("127.0.0.1", Number(port)).split(":")[1]);
    const read = (handle, then) => {
      const got = __thaw_net_poll_read(handle);
      if (got !== "pending") return then(got);
      __thaw_net_watch("tcp", handle, () => read(handle, then), true);
    };
    const accept = () => {
      const got = __thaw_net_poll_accept(listener);
      if (got === "err:pending") return void __thaw_net_watch("listener", listener, accept, true);
      const server = Number(got.split(":")[1]);
      // larger than a socket buffer: nothing may be lost
      __thaw_net_write(client, "ab".repeat(4 << 20));
      __thaw_net_shutdown(client);
      let bytes = 0;
      const drain = () => read(server, (chunk) => {
        if (chunk.startsWith("ok:")) { bytes += (chunk.length - 3) / 2; return drain(); }
        console.log("received " + bytes + " bytes, then " + chunk);
        __thaw_net_destroy(server); __thaw_net_destroy(client); __thaw_net_close_listener(listener);
      });
      drain();
    };
    setTimeout(accept, 0);
    return "listening";
  };
`);
console.log(JSON.stringify(callDynamic("echo", JSON.parse("[]"))));
// thaw-js's Console and the process members
loadScript(`
  globalThis.consoleProcess = () => {
    const lines = [];
    new console.Console({ write: (s) => lines.push(s) }).log("%s=%d", "n", 2);
    process.env.smoke = 1;
    return [lines[0].trim(), process.release.name, process.memoryUsage().rss > 0, process.report.signal, typeof process.env.smoke].join();
  };
`);
console.log(String(callDynamic("consoleProcess", JSON.parse("[]"))));
// a native error keeps its class, a compiled symbol is a symbol, a Buffer.prototype heir is not read as bytes
try {
  atob("*");
} catch (error) {
  console.log(error instanceof DOMException, error.name);
}
try {
  querystring.escape(Symbol("s") as any);
} catch (error) {
  console.log(error.name);
}
loadScript(`globalThis.heir = () => Object.create(Buffer.prototype);`);
console.log(typeof callDynamic("heir", JSON.parse("[]")));
// node:test `mock.timers` natives: virtual timers, and a mocked clock compiled `Date` reads too
loadScript(`
  globalThis.mocked = () => {
    const seen = [], clock = __thaw_test_mock_timers_enable({ now: 1000 });
    setTimeout(() => seen.push(Date.now()), 50);
    __thaw_test_mock_timers_tick(clock, 60);
    globalThis.unmock = () => __thaw_test_mock_timers_reset(clock);
    return seen.join();
  };
`);
console.log(String(callDynamic("mocked", JSON.parse("[]"))), Date.now(), new Date().getTime());
callDynamic("unmock", JSON.parse("[]"));
console.log(Date.now() > 1000000);
// Node's shape of the globals, and a compiled function's name
loadScript(`
  globalThis.shape = (f) => [
    f.name, Object.getOwnPropertyDescriptor(globalThis, "URL").enumerable, WritableStream.prototype[Symbol.toStringTag],
    process instanceof process.constructor, typeof process.stdout.on,
  ].join();
`);
function named() {}
const shape: any = getDynamicValue("shape");
console.log(String(shape(named)));
// node:crypto from compiled code
console.log(createHash("sha256").update("v8").digest("hex"));
console.log(randomUUID().length);
// an `any` value's tag, string keys and class name
const listValue: any = [1];
const symbolKey: any = Symbol("k");
const keyed: any = { [symbolKey]: 1, a: 2 };
class Named { v = 1 }
const holder: any = { c: new Named() };
console.log(Object.prototype.toString.call(listValue), Object.keys(keyed).join(), Object.values(keyed).join());
console.log(holder);
// an Error handed to the engine keeps its cause, non-enumerable
loadScript(`globalThis.causeOf = (e) => String(e.cause) + " " + Object.keys(e).length`);
const causeArgs: any = JSON.parse("[]");
causeArgs.push(new Error("o", { cause: "s" }));
console.log(String(callDynamic("causeOf", causeArgs)));
// a builtin's namespace used as a value
const osValue: any = osNamespace;
console.log(typeof osNamespace, typeof osValue.platform, typeof osValue.default, Object.keys(osValue).includes("platform"));
// the web globals: atob / btoa, performance, navigator, WebSocket
loadScript(`
  globalThis.webGlobals = () => {
    let refused; try { atob("a"); } catch (error) { refused = error.name; }
    performance.mark("a"); performance.measure("m", "a");
    return [btoa("h\\xffi"), atob(" aP9p "), refused, performance.getEntriesByName("m").length,
      Math.abs(performance.timeOrigin + performance.now() - Date.now()) < 1000, navigator.language,
      navigator.hardwareConcurrency > 0, typeof PerformanceObserver, WebSocket.OPEN].join();
  };
`);
console.log(String(callDynamic("webGlobals", JSON.parse("[]"))));
const histogram = createHistogram();
histogram.record(5);
console.log(atob(btoa("perf_hooks")), typeof hooksPerformance.now(), histogram.count);
// process members that reach the operating system
loadScript(`
  globalThis.members = () => {
    const code = (f) => { try { f(); } catch (e) { return e.code; } };
    const mask = process.umask(), old = process.umask("027"), now = process.umask(mask);
    process.on("SIGUSR2", (name) => console.log("signal", name));
    process.kill(process.pid, "SIGUSR2");
    return [old === mask, now === 0o27, process.kill(process.pid, 0), code(() => process.kill(process.pid, "NOPE")),
      process.getgroups().length > 0, code(() => process.setuid(0)) ?? "root", process.title, process.argv0.length > 0,
      process.moduleLoadList.length > 0, process.hasUncaughtExceptionCaptureCallback(),
      code(() => process.loadEnvFile("/nonexistent/.env")), code(() => process.binding("fs")) ?? "threw"].join();
  };
`);
console.log(String(callDynamic("members", JSON.parse("[]"))));
// node:vm: a sandbox is its context's global object, and a run can be limited
const sandbox: any = JSON.parse('{"x": 2}');
vm.createContext(sandbox);
vm.runInContext("var y = x * 3; z = y + 1; let kept = typeof process", sandbox);
console.log(Number(sandbox.y), Number(sandbox.z), String(vm.runInContext("kept + Object.keys(globalThis).sort().join()", sandbox)));
try {
  vm.runInNewContext("for (;;) {}", {}, { timeout: 20 });
} catch (error: any) {
  console.log(String(error.code));
}
// node:async_hooks: the store follows timers, ticks, microtasks, reactions and compiled await
const als = new AsyncLocalStorage<string>();
const stores: string[] = [];
const note = (what: string): void => { stores.push(what + "=" + String(als.getStore())); };
async function traced(): Promise<void> {
  await new Promise<void>((resolve) => { setTimeout(() => resolve(), 1); });
  note("await");
}
let timeouts = 0;
const hook = createHook({ init(_id: number, type: string) { if (type === "Timeout") timeouts++; } }).enable();
als.run("als", () => {
  setTimeout(() => note("timeout"), 1);
  process.nextTick(() => note("tick"));
  queueMicrotask(() => note("microtask"));
  Promise.resolve().then(() => note("then"));
  traced();
  // an accepted socket's events have no store, as in Node; the connecting side keeps its own
  const server = createNetServer((socket) => { socket.on("data", () => { note("accepted"); socket.end("pong"); server.close(); }); });
  server.listen(0, () => {
    const client = connect((server.address() as any).port, "127.0.0.1", () => { client.write("ping"); });
    client.on("data", () => note("client"));
  });
});
hook.disable();
const namespaced: any = asyncHooks;
process.on("exit", () => { console.log(stores.sort().join(), timeouts, typeof namespaced.executionAsyncId, Number(namespaced.asyncWrapProviders.NONE)); });
// node:v8 heap snapshot: V8's own graph
const snapshot: any = JSON.parse(readFileSync(String(v8.writeHeapSnapshot("/tmp/thaw-smoke.heapsnapshot")), "utf8"));
console.log(Number(snapshot.snapshot.node_count) > 1000, snapshot.nodes.length === snapshot.snapshot.node_count * snapshot.snapshot.meta.node_fields.length);
unlinkSync("/tmp/thaw-smoke.heapsnapshot");
// node:http2 (HPACK huffman natives); printed at exit, so its timing does not reorder the lines above
const h2Seen: string[] = [];
const h2Server: any = createHttp2Server();
h2Server.on("stream", (stream: any, headers: any) => {
  stream.respond({ ":status": 200, "x-long": String(headers["x-long"]) + "!" });
  stream.end("hi " + String(headers[":path"]));
});
h2Server.listen(0, "127.0.0.1", () => {
  const session: any = connectHttp2("http://127.0.0.1:" + Number((h2Server.address() as any).port));
  const h2Request: any = session.request({ ":path": "/h2c", "x-long": "www.example.com" });
  h2Request.on("response", (h: any) => { h2Seen.push(String(h[":status"]) + " " + String(h["x-long"])); });
  h2Request.on("data", (chunk: any) => { h2Seen.push(String(chunk)); });
  h2Request.on("end", () => { session.close(); h2Server.close(); });
  h2Request.end();
});
process.on("exit", () => { console.log(h2Seen.join()); });
