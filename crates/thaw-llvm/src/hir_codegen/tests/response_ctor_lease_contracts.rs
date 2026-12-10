// A dynamic-class instance held in a local (`const r = new Response("hi")`) owns one handle lease. The release of the
// local must drop it, also when a closure captures the local (an `await` inside a call argument is lowered through an
// immediately-invoked closure that promotes `r` to a shared cell with a lease of its own). Before, every request of an
// AOT `createServer` handler leaked the whole Response object graph (~18 KB). Run with the release-locals pass thaw-cli
// applies (`THAW_TEST_RELEASE_LOCALS`). Expected output from node 22.

#[test]
fn response_in_an_async_local_does_not_leak_its_leases() {
    let source = r##"function maxRssKb(): number { return process.resourceUsage().maxRSS; }

let total = 0;
function take(text: string): void { total += text.length; }

async function once(): Promise<void> {
  const r = new Response("hi");
  take(await r.text());
}

async function plain(): Promise<void> {
  const r = new Response("hello");
  const text = await r.text();
  take(text);
}

async function main(): Promise<void> {
  for (let i = 0; i < 2000; i++) { await once(); await plain(); }
  const before = maxRssKb();
  for (let i = 0; i < 30000; i++) { await once(); await plain(); }
  const grown = maxRssKb() - before;
  console.log("total", total);
  // 60000 Responses leaked ~18KB each (~1GB) before the fix; the steady state is flat apart from allocator noise.
  console.log("peak rss growth under 60MB:", before > 0 && grown < 60 * 1024);
}
"##;
    assert_eq!(
        compile_and_run_with_env(source, "response_ctor_leases", &[("THAW_TEST_RELEASE_LOCALS", "1")]),
        "total 224000\npeak rss growth under 60MB: true\n"
    );
}
