// An `async` callback handed to a `=> void` slot used to leak its Promise (~560 B per call): the slot's caller
// never discards a result. The slot now sees a wrapper that drops the promise reference; the body still runs to
// completion, and a rejection nobody observed is still reported. Expected output from node 22.

#[test]
fn async_callback_in_a_void_slot_does_not_leak_and_still_settles() {
    let source = r##"function maxRssKb(): number { return process.resourceUsage().maxRSS; }

let started = 0;
let finished = 0;
function run(cb: () => void): void { cb(); }

async function main(): Promise<void> {
  process.on("unhandledRejection", (reason: any) => { console.log("unhandled", reason.message); });
  const h = async () => { started++; await Promise.resolve(); finished++; };
  const batch = async (): Promise<void> => {
    for (let i = 0; i < 5000; i++) run(h);
    await new Promise<void>((resolve) => setTimeout(resolve, 5));
  };
  for (let b = 0; b < 4; b++) await batch();
  const before = maxRssKb();
  for (let b = 0; b < 60; b++) await batch();
  const grown = maxRssKb() - before;
  console.log("started", started, "finished", finished);
  console.log("peak rss growth under 40MB:", before > 0 && grown < 40 * 1024);
  run(async () => { throw new Error("boom"); });
  await new Promise<void>((resolve) => setTimeout(resolve, 20));
}
"##;
    assert_eq!(
        compile_and_run(source, "void_slot_promise"),
        "started 320000 finished 320000\npeak rss growth under 40MB: true\nunhandled boom\n"
    );
}

// The wrapper is a second closure for the same callback: `off(fn)` after `on(fn)` must still find it. Expected
// output from node 22.
#[test]
fn async_callback_through_a_void_slot_keeps_its_identity_for_off() {
    let source = r##"const listeners: Array<() => void> = [];
function on(cb: () => void): void { listeners.push(cb); }
function off(cb: () => void): void {
  for (let i = 0; i < listeners.length; i++) {
    if (listeners[i] === cb) { listeners.splice(i, 1); return; }
  }
}

async function main(): Promise<void> {
  const h = async () => { console.log("ran"); };
  on(h);
  console.log(listeners.length);
  off(h);
  console.log(listeners.length);
  on(h);
  on(h);
  off(h);
  console.log(listeners.length);
}
"##;
    assert_eq!(compile_and_run(source, "void_slot_identity"), "1\n0\n1\n");
}
