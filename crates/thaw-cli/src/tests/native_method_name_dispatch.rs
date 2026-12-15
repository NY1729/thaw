// User classes and object literals with methods named like builtin collection methods (add/get/set/has/push/keys/
// clear/delete) must not reach the native Map/Set/Array dispatch when called through `as any`, a typed receiver, an
// optional or a union receiver. Real Map/Set receivers keep the native path. Expected output recorded from Node.
// An error thrown synchronously by an inherited method keeps its `code` through the cast, `any` variable and typed forms.
#[test]
fn error_code_survives_a_dynamic_call_on_a_class_extending_a_js_class() {
    any_cast_receiver_check(
        "error_code",
        "import { Transform } from 'node:stream';
class Echo extends Transform {
  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void { cb(null, chunk); }
}
const t = new Echo();
try { (t as any).write('x', 'badenc', () => {}); } catch (e: any) { console.log('cast', e.code, e.name); }
const a: any = t;
try { a.write('x', 'badenc', () => {}); } catch (e: any) { console.log('var', e.code, e.name); }
try { t.write('x', 'badenc' as any, () => {}); } catch (e: any) { console.log('typed', e.code, e.name); }
",
        "cast ERR_UNKNOWN_ENCODING TypeError\nvar ERR_UNKNOWN_ENCODING TypeError\ntyped ERR_UNKNOWN_ENCODING TypeError\n",
    );
}

#[test]
fn user_methods_named_like_builtins_dispatch_to_the_user_class() {
    any_cast_receiver_check(
        "builtin_names",
        "class Coll {
  items: number[] = [];
  add(x: number): number { this.items.push(x); return this.items.length; }
  get(i: number): number { return this.items[i]; }
  set(i: number, v: number): void { this.items[i] = v; }
  has(x: number): boolean { return this.items.includes(x); }
  push(x: number): string { return 'p' + x; }
  keys(): string { return 'k'; }
  clear(): string { return 'cleared'; }
  delete(x: number): string { return 'd' + x; }
}
const out: string[] = [];
function t(label: string, f: () => any) { try { out.push(label + '=' + String(f())); } catch (e: any) { out.push(label + ':' + e.message); } }
const c = new Coll();
const a: any = c;
t('typed-add', () => c.add(1));
t('cast-add', () => (c as any).add(2));
t('var-add', () => a.add(3));
t('cast-get', () => (c as any).get(0));
t('cast-set', () => { (c as any).set(0, 9); return c.get(0); });
t('cast-has', () => (c as any).has(9));
t('cast-push', () => (c as any).push(4));
t('cast-keys', () => (c as any).keys());
t('cast-clear', () => (c as any).clear());
t('cast-delete', () => (c as any).delete(4));
const u: Coll | undefined = c;
t('opt-add', () => u?.add(5));
t('union-has', () => { const v: Coll | string = c; return typeof v === 'string' ? 's' : v.has(5); });
const lit = { add(x: number) { return 'lit' + x; }, get(i: number) { return 'g' + i; } };
t('lit-add', () => lit.add(1));
t('lit-cast-add', () => (lit as any).add(2));
t('lit-cast-get', () => (lit as any).get(3));
const real = new Set<number>([1]);
t('set-cast-add', () => { (real as any).add(7); return (real as any).has(7); });
const m = new Map<string, number>([['a', 1]]);
t('map-cast-get', () => (m as any).get('a'));
console.log(out.join('\\n'));
",
        "typed-add=1\ncast-add=2\nvar-add=3\ncast-get=1\ncast-set=9\ncast-has=true\ncast-push=p4\ncast-keys=k\ncast-clear=cleared\ncast-delete=d4\nopt-add=4\nunion-has=true\nlit-add=lit1\nlit-cast-add=lit2\nlit-cast-get=g3\nset-cast-add=true\nmap-cast-get=1\n",
    );
}
