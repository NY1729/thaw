// Class alias wrappers (`const a: any = instance`) are released when nothing references them and keep identity
// while held. Expected output from node 22.

/// The second alias of an instance is a lookup hit whose lease moves to the caller: under the engine's GC
/// stress a wrong ownership mark there is a use-after-free or a double release.
#[test]
fn class_alias_lookup_hit_survives_gc_stress() {
    let source = r#"
class Dog { name: string = 'd'; legs: number = 4; }
function main(): void {
  let total = 0;
  for (let i = 0; i < 120; i++) {
    const t = new Dog();
    const a: any = t;
    const b: any = t;
    if (a !== b) total += 1000000;
    a.tag = i;
    total += b.name.length + b.legs + b.tag - i;
  }
  console.log("total", total);
}
"#;
    assert_eq!(
        compile_and_run_with_env(source, "class_alias_lookup_hit_stress", &[("THAW_JS_GC_STRESS", "1")]),
        "total 600\n"
    );
}

#[test]
fn class_alias_wrappers_are_released_and_keep_identity_while_held() {
    // 40000 aliased instances (every other one aliased twice, the second alias being a lookup hit) must not
    // accumulate: wrapper, callbacks, handle slots and native pin are released once nothing references the
    // alias. While an alias is held, re-aliasing returns the same object, and an extra key set on a held
    // instance survives.
    // INTERIM PIN: a wrapper with extras (`held.tag`) is kept in a strong set in dynamic_prelude.js
    // (thawExtrasPinned); the `extra kept ...` line after the churn fails if that pin is removed before extras
    // have native storage.
    let source = r#"
class Dog { name: string = 'd'; legs: number = 4; }
class Puppy extends Dog { age: number = 1; }

function setExtra(t: Dog): void { const a: any = t; a.tag = 'kept'; }

// Peak resident set size in KB (process.memoryUsage().rss is a JS-heap estimate, not the native heap).
function maxRssKb(): number { return process.resourceUsage().maxRSS; }

function churn(): number {
  let total = 0;
  for (let i = 0; i < 40000; i++) {
    const t = new Dog();
    const a: any = t;
    total += JSON.stringify(a).length;
    if (i % 2 === 1) {
      const b: any = t;
      if (a !== b) total += 1000000;
    }
  }
  return total;
}

function sameWhileHeld(t: Dog): boolean { const a: any = t; const b: any = t; return a === b; }

function main(): void {
  const held = new Dog();
  console.log("identity", sameWhileHeld(held));
  setExtra(held);
  const frozen = new Dog();
  Object.freeze(frozen);
  const puppy = new Puppy();
  const before = maxRssKb();
  const total = churn();
  // 40000 aliases grew the peak by ~320MB before handle slots were reused (7.7KB per alias); ~35MB now.
  const grown = maxRssKb() - before;
  console.log("total", total);
  console.log("peak rss growth under 100MB:", before > 0 && grown < 100 * 1024);
  const c: any = held;
  console.log("extra", c.tag, JSON.stringify(c), Object.keys(c).join(","));
  console.log("held identity", sameWhileHeld(held));
  const f: any = frozen;
  console.log("frozen", Object.isFrozen(f), JSON.stringify(f));
  const p: any = puppy;
  console.log("puppy", Object.keys(p).join(","), p instanceof Puppy, JSON.stringify(p));
}
"#;
    assert_eq!(
        compile_and_run(source, "class_alias_wrappers_released"),
        "identity true\n\
total 840000\n\
peak rss growth under 100MB: true\n\
extra kept {\"name\":\"d\",\"legs\":4,\"tag\":\"kept\"} name,legs,tag\n\
held identity true\n\
frozen true {\"name\":\"d\",\"legs\":4}\n\
puppy name,legs,age true {\"name\":\"d\",\"legs\":4,\"age\":1}\n"
    );
}
