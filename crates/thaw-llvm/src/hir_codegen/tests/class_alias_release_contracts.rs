// Class alias wrappers (`const a: any = instance`) are released when nothing references them and keep identity
// while held. Expected output from node 22.

#[test]
fn class_alias_wrappers_are_released_and_keep_identity_while_held() {
    // 20000 aliased instances must not accumulate (wrapper, callbacks and native pin are released
    // once nothing references the alias); while an alias is held, re-aliasing returns the same object.
    // INTERIM PIN: a wrapper with extras (`held.tag`) is kept in a strong set in dynamic_prelude.js
    // (thawExtrasPinned) because its JS shadow target is the only store of `tag`. The `extra kept ...`
    // line after 20000 churned aliases fails if that pin is removed before extras have native storage.
    let source = r#"
class Dog { name: string = 'd'; legs: number = 4; }
class Puppy extends Dog { age: number = 1; }

function setExtra(t: Dog): void { const a: any = t; a.tag = 'kept'; }

function churn(): number {
  let total = 0;
  for (let i = 0; i < 20000; i++) {
    const t = new Dog();
    const a: any = t;
    total += JSON.stringify(a).length;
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
  const before = process.memoryUsage().rss;
  const total = churn();
  const grown = process.memoryUsage().rss - before;
  console.log("total", total);
  console.log("rss growth under 150MB:", grown < 150 * 1024 * 1024);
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
total 420000\n\
rss growth under 150MB: true\n\
extra kept {\"name\":\"d\",\"legs\":4,\"tag\":\"kept\"} name,legs,tag\n\
held identity true\n\
frozen true {\"name\":\"d\",\"legs\":4}\n\
puppy name,legs,age true {\"name\":\"d\",\"legs\":4,\"age\":1}\n"
    );
}
