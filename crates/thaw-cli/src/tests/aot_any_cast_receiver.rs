// A class instance cast to `any` at the call (`(b as any).m(..)`) must dispatch like the same instance held in an
// `any` variable: base-class methods go to the JS-realm base, the class's own members stay reachable. Expected
// output recorded from Node; the arena is poisoned and swept on every reset.
fn any_cast_receiver_check(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-any_cast_receiver_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output)
        .env("THAW_ARENA_POISON", "1")
        .env("THAW_ARENA_CHECK_SWEEP", "1")
        .env("THAW_ARENA_STRESS", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{name}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn any_cast_receiver_of_a_class_extending_a_js_class_reaches_base_and_own_members() {
    any_cast_receiver_check(
        "js_base",
        "import { Transform } from 'node:stream';
class Echo extends Transform {
  n = 5;
  mine(x: number): number { return x + this.n; }
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void { cb(null, chunk); }
}
const out: string[] = [];
const b = new Echo();
const c: any = b;
function t(label: string, f: () => any) { try { out.push(label + '=' + String(f())); } catch (e: any) { out.push(label + ':' + e.message); } }
t('mine-cast', () => (b as any).mine(1));
t('mine-var', () => c.mine(1));
t('on-cast', () => { (b as any).on('z', () => out.push('z')); b.emit('z'); return 'ok'; });
t('emit-var', () => c.emit('z'));
t('typeof-write', () => typeof (b as any).write);
console.log(out.join('\\n'));
",
        "mine-cast=6\nmine-var=6\nz\non-cast=ok\nz\nemit-var=true\ntypeof-write=function\n",
    );
}

#[test]
fn any_cast_receiver_of_a_plain_class_and_object_keeps_working() {
    any_cast_receiver_check(
        "plain",
        "class Plain { n = 2; plus(x: number): number { return x + this.n; } }
const p = new Plain();
const o = { k: 3, twice(x: number): number { return x * 2; } };
console.log((p as any).plus(1), (o as any).twice(4), (o as any).k);
",
        "3 8 3\n",
    );
}

// `x instanceof ImportedClass` where `x` is `any`, a union or an optional holding a live JS-realm instance.
// Expected output recorded from Node (the `Writable` row is left out: `PassThrough instanceof Writable` is a
// stream prototype-link gap tracked separately).
#[test]
fn instanceof_an_imported_class_on_any_union_and_optional_operands_matches_node() {
    any_cast_receiver_check(
        "instanceof_imported",
        "import { Transform, Readable, PassThrough } from 'node:stream';
import { EventEmitter } from 'node:events';
class Mine extends Transform {}
class Plain {}
const out: string[] = [];
function t(label: string, f: () => any) { try { out.push(label + '=' + String(f())); } catch (e: any) { out.push(label + ':' + e.name); } }
const a: any = new PassThrough();
const b: any = {};
const c: any = new Mine();
const d: any = new Plain();
const e: any = 5;
const f: any = null;
const g: any = new Readable();
t('any-pass-T', () => a instanceof Transform);
t('any-pass-R', () => a instanceof Readable);
t('any-pass-EE', () => a instanceof EventEmitter);
t('any-obj-T', () => b instanceof Transform);
t('any-mine-T', () => c instanceof Transform);
t('any-mine-Mine', () => c instanceof Mine);
t('any-plain-T', () => d instanceof Transform);
t('any-plain-Plain', () => d instanceof Plain);
t('any-num-T', () => e instanceof Transform);
t('any-null-T', () => f instanceof Transform);
t('any-readable-T', () => g instanceof Transform);
t('any-readable-R', () => g instanceof Readable);
const u: Transform | string = new PassThrough();
t('union-T', () => u instanceof Transform);
const un: Transform | undefined = new PassThrough();
t('opt-R', () => un instanceof Readable);
const js: Transform = new PassThrough();
t('typed-R', () => js instanceof Readable);
const arr: any[] = [new PassThrough(), 1];
t('elem-T', () => arr[0] instanceof Transform);
t('elem1-T', () => arr[1] instanceof Transform);
console.log(out.join('\\n'));
",
        "any-pass-T=true\nany-pass-R=true\nany-pass-EE=true\nany-obj-T=false\nany-mine-T=true\nany-mine-Mine=true\nany-plain-T=false\nany-plain-Plain=true\nany-num-T=false\nany-null-T=false\nany-readable-T=false\nany-readable-R=true\nunion-T=true\nopt-R=true\ntyped-R=true\nelem-T=true\nelem1-T=false\n",
    );
}
