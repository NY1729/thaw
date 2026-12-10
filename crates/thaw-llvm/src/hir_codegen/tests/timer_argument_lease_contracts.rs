// A native array passed as an extra timer argument is a live view; the timer call must not leak the leases it
// takes (the callee lookup, the callback registration and the argument projections). Expected output from node 22.

#[test]
fn timer_array_argument_stays_live_and_does_not_leak_leases() {
    let source = r##"function maxRssKb(): number { return process.resourceUsage().maxRSS; }

async function main(): Promise<void> {
  // the callback sees later writes to the array it was given
  const shared = [1, 2, 3];
  const seen: number[] = [];
  setTimeout((a: number[], k: number) => { seen.push(a.length, k); }, 1, shared, 7);
  shared.push(4);
  await new Promise<void>((resolve) => setTimeout(resolve, 20));
  console.log("seen", seen.join(","));

  let fired = 0;
  const cb = (a: number[]): void => { fired += a.length; };
  const batch = async (): Promise<void> => {
    for (let i = 0; i < 500; i++) {
      const arr = [1, 2, 3];
      setTimeout(cb, 0, arr);
    }
    await new Promise<void>((resolve) => setTimeout(resolve, 30));
  };
  for (let b = 0; b < 4; b++) await batch();
  const before = maxRssKb();
  for (let b = 0; b < 80; b++) await batch();
  const grown = maxRssKb() - before;
  console.log("fired", fired);
  // 40000 timers leaked ~1.7KB each (~70MB) before the fix; the steady state is flat apart from allocator noise.
  console.log("peak rss growth under 30MB:", before > 0 && grown < 30 * 1024);
}
"##;
    assert_eq!(
        compile_and_run(source, "timer_array_argument_leases"),
        "seen 4,7\nfired 126000\npeak rss growth under 30MB: true\n"
    );
}
