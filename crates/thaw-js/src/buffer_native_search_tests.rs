//! Buffer search, compare, concat, copy, subarray and the default-encoding fast paths run natively
//! (`__thaw_bytes_find`, `__thaw_bytes_cmp`, typed `set`, the native subarray) instead of per-byte JS loops and
//! species lookups. The probe is the JS run unchanged under Node 22; its stdout is inlined as the expected text.
//! No Node needed at test time.
#[cfg(test)]
use super::*;

const PROBE: &str = r#"
var out = [];
function P(l, f) { var r; try { r = f(); } catch (e) { r = e.constructor.name + '|' + e.code; } out.push(l + ' => ' + (typeof r === 'object' ? JSON.stringify(r) : String(r))); }
var b = Buffer.from('hello world, hello buffer');
P('idx str', () => b.indexOf('hello'));
P('idx str from', () => b.indexOf('hello', 1));
P('idx str neg', () => b.indexOf('hello', -10));
P('idx miss', () => b.indexOf('zzz'));
P('idx num', () => b.indexOf(111));
P('idx num from', () => b.indexOf(111, 5));
P('idx num 256+', () => b.indexOf(111 + 256));
P('idx buf', () => b.indexOf(Buffer.from('buffer')));
P('idx empty', () => b.indexOf(''));
P('idx empty from', () => b.indexOf('', 3));
P('idx empty big', () => b.indexOf('', 99));
P('idx from big', () => b.indexOf('h', 99));
P('idx from NaN', () => b.indexOf('h', NaN));
P('idx hex', () => b.indexOf('6c6c', 'hex'));
P('idx needle>hay', () => b.indexOf(Buffer.alloc(100)));
P('idx at end', () => b.indexOf('r'));
P('last str', () => b.lastIndexOf('hello'));
P('last from', () => b.lastIndexOf('hello', 5));
P('last from 0', () => b.lastIndexOf('hello', 0));
P('last neg', () => b.lastIndexOf('hello', -10));
P('last num', () => b.lastIndexOf(111));
P('last miss', () => b.lastIndexOf('zzz'));
P('last empty', () => b.lastIndexOf(''));
P('last NaN', () => b.lastIndexOf('o', NaN));
P('last big', () => b.lastIndexOf('r', 999));
P('includes', () => b.includes('world'));
P('includes miss', () => b.includes('worlds'));
var sub = Buffer.from('xxabcxx').subarray(2, 5);
P('subview idx', () => sub.indexOf('c'));
P('subview idx2', () => sub.indexOf('x'));
P('subview last', () => sub.lastIndexOf('a'));
P('cmp eq', () => Buffer.compare(Buffer.from('abc'), Buffer.from('abc')));
P('cmp lt', () => Buffer.compare(Buffer.from('abc'), Buffer.from('abd')));
P('cmp gt', () => Buffer.compare(Buffer.from('abd'), Buffer.from('abc')));
P('cmp prefix', () => Buffer.compare(Buffer.from('ab'), Buffer.from('abc')));
P('cmp prefix2', () => Buffer.compare(Buffer.from('abc'), Buffer.from('ab')));
P('cmp empty', () => Buffer.compare(Buffer.alloc(0), Buffer.alloc(0)));
P('cmp ranges', () => Buffer.from('xxabc').compare(Buffer.from('abcyy'), 0, 3, 2, 5));
P('cmp ranges lt', () => Buffer.from('xxabc').compare(Buffer.from('abdyy'), 0, 3, 2, 5));
P('cmp ranges short', () => Buffer.from('xxabc').compare(Buffer.from('abcyy'), 0, 5, 2, 5));
P('equals', () => Buffer.from('abc').equals(Buffer.from('abc')));
P('equals ne', () => Buffer.from('abc').equals(Buffer.from('abd')));
P('equals len', () => Buffer.from('abc').equals(Buffer.from('abcd')));
P('equals u8', () => Buffer.from('abc').equals(new Uint8Array([97, 98, 99])));
P('concat', () => Buffer.concat([Buffer.from('ab'), Buffer.from('cd'), Buffer.alloc(0), Buffer.from('e')]).toString());
P('concat total short', () => Buffer.concat([Buffer.from('abc'), Buffer.from('def')], 4).toString());
P('concat total long', () => Buffer.concat([Buffer.from('abc')], 5).toJSON().data);
P('concat empty', () => Buffer.concat([]).length);
P('concat u8', () => Buffer.concat([new Uint8Array([1, 2]), Buffer.from([3])]).toJSON().data);
P('concat view', () => Buffer.concat([Buffer.from('xxabcxx').subarray(2, 5), Buffer.from('Z')]).toString());
P('copy', () => { var t = Buffer.alloc(6, '.'); var n = Buffer.from('abcdef').copy(t, 1, 1, 4); return n + ':' + t.toString(); });
P('copy trunc', () => { var t = Buffer.alloc(3, '.'); var n = Buffer.from('abcdef').copy(t, 1); return n + ':' + t.toString(); });
P('copy overlap', () => { var t = Buffer.from('abcdef'); var n = t.copy(t, 2, 0, 4); return n + ':' + t.toString(); });
P('copy overlap back', () => { var t = Buffer.from('abcdef'); var n = t.copy(t, 0, 2); return n + ':' + t.toString(); });
P('copy none', () => Buffer.from('abc').copy(Buffer.alloc(2), 5));
var big = Buffer.from('0123456789');
P('sub 2,5', () => big.subarray(2, 5).toString());
P('sub neg', () => big.subarray(-3).toString());
P('sub neg2', () => big.subarray(-5, -2).toString());
P('sub undef', () => big.subarray().toString());
P('sub NaN', () => big.subarray(NaN, 3).toString());
P('sub big', () => big.subarray(8, 99).toString());
P('sub inverted', () => big.subarray(5, 2).length);
P('sub str idx', () => big.subarray('2', '4').toString());
P('sub frac', () => big.subarray(1.9, 4.2).toString());
P('sub is Buffer', () => Buffer.isBuffer(big.subarray(1)) + ':' + (big.subarray(1) instanceof Buffer));
P('sub shares memory', () => { var v = big.subarray(1, 3); v[0] = 65; return big.toString(); });
P('sub offset', () => big.subarray(3).byteOffset - big.byteOffset);
P('slice shares', () => { var v = big.slice(0, 2); v[1] = 66; return big.toString(); });
P('sub of sub', () => big.subarray(2).subarray(1, 3).toString());
P('sub species ignored', () => { var b = Buffer.from('abc'); b.constructor = Array; return Buffer.isBuffer(b.subarray(1)); });
P('from str default', () => Buffer.from('h\u00e9').toString('hex'));
P('from str utf8', () => Buffer.from('h\u00e9', 'utf8').toString('hex'));
P('from str latin1', () => Buffer.from('h\u00e9', 'latin1').toString('hex'));
P('toString default', () => Buffer.from([104, 195, 169]).toString());
P('toString range', () => Buffer.from([104, 195, 169, 33]).toString(undefined, 1, 3));
P('toString utf8 name', () => Buffer.from([104, 195, 169]).toString('UTF-8'));
console.log(out.join('\n'));
"#;

const EXPECTED: &str = r#"idx str => 0
idx str from => 13
idx str neg => -1
idx miss => -1
idx num => 4
idx num from => 7
idx num 256+ => 4
idx buf => 19
idx empty => 0
idx empty from => 3
idx empty big => 25
idx from big => -1
idx from NaN => 0
idx hex => 2
idx needle>hay => -1
idx at end => 8
last str => 13
last from => 0
last from 0 => 0
last neg => 13
last num => 17
last miss => -1
last empty => 25
last NaN => 17
last big => 24
includes => true
includes miss => false
subview idx => 2
subview idx2 => -1
subview last => 0
cmp eq => 0
cmp lt => -1
cmp gt => 1
cmp prefix => -1
cmp prefix2 => 1
cmp empty => 0
cmp ranges => 0
cmp ranges lt => -1
cmp ranges short => -1
equals => true
equals ne => false
equals len => false
equals u8 => true
concat => abcde
concat total short => abcd
concat total long => [97,98,99,0,0]
concat empty => 0
concat u8 => [1,2,3]
concat view => abcZ
copy => 3:.bcd..
copy trunc => 2:.ab
copy overlap => 4:ababcd
copy overlap back => 4:cdefef
copy none => 0
sub 2,5 => 234
sub neg => 789
sub neg2 => 567
sub undef => 0123456789
sub NaN => 012
sub big => 89
sub inverted => 0
sub str idx => 23
sub frac => 123
sub is Buffer => true:true
sub shares memory => 0A23456789
sub offset => 3
slice shares => 0B23456789
sub of sub => 34
sub species ignored => true
from str default => 68c3a9
from str utf8 => 68c3a9
from str latin1 => 68e9
toString default => hé
toString range => é
toString utf8 name => hé"#;

#[test]
fn buffer_search_compare_concat_copy_subarray_match_node() {
    let mut it = Interp::new();
    it.run(PROBE).expect("probe runs");
    assert_eq!(it.out.join("\n"), EXPECTED);
}
