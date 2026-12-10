// An extra key that points back at the instance's own `any` alias forms a cycle through the host's extras record
// (host.rs NATIVE_EXTRAS: record -> shadow target -> alias wrapper). The cycle must be collectable once the instance
// is unreferenced (bounded growth over many instances), while instances that compiled code still references keep
// their extras and their alias identity. Expected output from node 22.

#[test]
fn class_alias_extras_pointing_at_their_own_wrapper_are_collected() {
    let source = r#"
class Dog { name: string = 'd'; legs: number = 4; }

// Peak resident set size in KB (process.memoryUsage().rss is a JS-heap estimate, not the native heap).
function maxRssKb(): number { return process.resourceUsage().maxRSS; }

function viaSelf(t: Dog, i: number): number {
  const a: any = t;
  a.self = a;
  a.tag = i;
  return a.self === a ? a.tag : -1000000;
}

function churn(n: number): number {
  let total = 0;
  for (let i = 0; i < n; i++) {
    const t = new Dog();
    total += viaSelf(t, i);
  }
  return total;
}

function revive(t: Dog): string {
  const a: any = t;
  return [a.self === a, a.tag, a.self.self === a, Object.keys(a).join(',')].join('|');
}

function main(): void {
  // instances compiled code keeps: their alias is dropped, but extras and identity must survive the churn below
  const keep: Dog[] = [];
  for (let i = 0; i < 20; i++) {
    const d = new Dog();
    viaSelf(d, 100 + i);
    keep.push(d);
  }
  const before = maxRssKb();
  const total = churn(3000);
  // ~100KB of wrapper graph per instance (300MB for 3000) while the cycle was never collected
  const grown = maxRssKb() - before;
  console.log("total", total);
  console.log("peak rss growth under 100MB:", before > 0 && grown < 100 * 1024);
  let intact = 0;
  for (let i = 0; i < keep.length; i++) {
    if (revive(keep[i]) === "true|" + (100 + i) + "|true|name,legs,self,tag") intact++;
  }
  console.log("kept instances intact", intact);
}
"#;
    assert_eq!(
        compile_and_run(source, "class_alias_extras_cycle_collected"),
        "total 4498500\n\
peak rss growth under 100MB: true\n\
kept instances intact 20\n"
    );
}
