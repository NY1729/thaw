use super::*;

/// Run `src` and join its console.log lines with `|` (or the uncaught error text).
fn one(src: &str) -> String {
    let mut it = Interp::new();
    match it.run(src) {
        Ok(_) => it.out.join("|"),
        Err(Ctl::Throw(v)) => format!("Uncaught {}", it.to_str(&v)),
        Err(_) => "stray completion".into(),
    }
}

// `Array.prototype` is an Array exotic object. Expectations are Node 22 (v22.23.1) output, from:
//   console.log(Array.isArray(Array.prototype), Object.prototype.toString.call(Array.prototype));
//   console.log(Array.prototype.length, JSON.stringify(Object.getOwnPropertyDescriptor(Array.prototype, 'length')));
//   console.log(JSON.stringify(Object.getOwnPropertyNames(Array.prototype)));
//   console.log(JSON.stringify(Array.prototype)); console.log(Array.prototype);

#[test]
fn array_prototype_is_an_array() {
    assert_eq!(
        one("console.log(Array.isArray(Array.prototype), Object.prototype.toString.call(Array.prototype));"),
        "true [object Array]"
    );
}

#[test]
fn array_prototype_length_descriptor() {
    assert_eq!(
        one("const d = Object.getOwnPropertyDescriptor(Array.prototype, 'length'); console.log(Array.prototype.length, JSON.stringify(d));"),
        "0 {\"value\":0,\"writable\":true,\"enumerable\":false,\"configurable\":false}"
    );
}

#[test]
fn array_prototype_own_names_start_with_length() {
    assert_eq!(
        one("console.log(JSON.stringify(Object.getOwnPropertyNames(Array.prototype)));"),
        "[\"length\",\"constructor\",\"at\",\"concat\",\"copyWithin\",\"fill\",\"find\",\"findIndex\",\"findLast\",\"findLastIndex\",\"lastIndexOf\",\"pop\",\"push\",\"reverse\",\"shift\",\"unshift\",\"slice\",\"sort\",\"splice\",\"includes\",\"indexOf\",\"join\",\"keys\",\"entries\",\"values\",\"forEach\",\"filter\",\"flat\",\"flatMap\",\"map\",\"every\",\"some\",\"reduce\",\"reduceRight\",\"toReversed\",\"toSorted\",\"toSpliced\",\"with\",\"toLocaleString\",\"toString\"]"
    );
}

#[test]
fn array_prototype_json_and_inspect() {
    assert_eq!(one("console.log(JSON.stringify(Array.prototype));"), "[]");
    assert_eq!(one("console.log(Array.prototype);"), "Object(0) []");
}

#[test]
fn object_created_from_array_prototype_stays_plain() {
    assert_eq!(
        one("const o = Object.create(Array.prototype); console.log(Array.isArray(o), Object.prototype.toString.call(o), JSON.stringify(o), o.length, o[0]);"),
        "false [object Object] {} 0 undefined"
    );
    assert_eq!(
        one("const o = Object.create(Array.prototype); o[0] = 5; console.log(o[0], o.length, Array.isArray(o), Array.prototype[0]);"),
        "5 0 false undefined"
    );
    assert_eq!(
        one("const o = Object.create(Array.prototype); let n = 0; for (const x of o) n++; console.log('iter', n, typeof o.push);"),
        "iter 0 function"
    );
    assert_eq!(
        one("const o = Object.create(Array.prototype); o.length = 2; console.log(o.length, Array.isArray(o));"),
        "2 false"
    );
}

#[test]
fn array_prototype_mutators_and_cleanup() {
    assert_eq!(
        one("console.log(Array.prototype.push(1), Array.prototype[0], Array.prototype.length); Array.prototype.length = 0; console.log(Array.prototype.length, Object.getOwnPropertyNames(Array.prototype).length, Array.prototype[0]);"),
        "1 1 1|0 40 undefined"
    );
}

#[test]
fn array_prototype_is_not_spread_by_concat_as_elements() {
    assert_eq!(
        one("console.log([].concat(Array.prototype).length, Array.prototype.concat([1], [2]).length);"),
        "0 2"
    );
}

#[test]
fn instances_are_unchanged() {
    assert_eq!(one("console.log([].length, Array.isArray([]));"), "0 true");
    assert_eq!(
        one("class A extends Array {} const a = new A(); a.push(3); console.log(Array.isArray(a), a.length, a[0]);"),
        "true 1 3"
    );
    assert_eq!(
        one("const z = [1, 2]; Object.setPrototypeOf(z, Array.prototype); console.log(z.length, Array.isArray(z), z[1]);"),
        "2 true 2"
    );
}

// Array.prototype.sort (native stable merge sort). Expectations are Node 22 output.
#[test]
fn sort_default_is_string_order() {
    assert_eq!(
        one("console.log([10,9,1,100,undefined,'b','a',null,2].sort().join());"),
        "1,10,100,2,9,a,b,,"
    );
}

#[test]
fn sort_default_utf16_order() {
    assert_eq!(
        one("console.log(['\\u{1F600}','\\uFFFF','a'].sort().map(s=>s.codePointAt(0).toString(16)).join());"),
        "61,1f600,ffff"
    );
}

#[test]
fn sort_undefined_last_and_holes() {
    assert_eq!(
        one("var a=[3,undefined,1,,2]; a.sort(); console.log(a.length, 3 in a, 4 in a, a[0], a[1], a[2], a[3]);"),
        "5 true false 1 2 3 undefined"
    );
}

#[test]
fn sort_comparator_is_stable_and_coerces() {
    assert_eq!(
        one("var a=[]; for(var i=0;i<40;i++) a.push({k:i%3,i:i}); a.sort((x,y)=>x.k-y.k); var ok=true; for(var i=1;i<40;i++) if(a[i-1].k>a[i].k||(a[i-1].k==a[i].k&&a[i-1].i>a[i].i)) ok=false; console.log(ok);"),
        "true"
    );
    assert_eq!(
        one("console.log([3,1,2].sort(()=>NaN).join(), [3,1,2].sort((a,b)=>String(a-b)).join());"),
        "3,1,2 1,2,3"
    );
}

#[test]
fn sort_exceptions_and_mutation() {
    assert_eq!(
        one("try{[2,1].sort(()=>{throw new Error('boom')})}catch(e){console.log(e.message)}"),
        "boom"
    );
    assert_eq!(
        one("try{[{toString(){throw new Error('ts')}},1].sort()}catch(e){console.log(e.message)}"),
        "ts"
    );
    assert_eq!(
        one("try{[1].sort(5)}catch(e){console.log(e.constructor.name)}"),
        "TypeError"
    );
    assert_eq!(one("var a=[3,2,1]; a.sort((x,y)=>{a.length=0; return x-y}); console.log(a.join(), a.length)"), "1,2,3 3");
    assert_eq!(
        one("var a=[5,4,3,2,1,0]; console.log(a.sort(()=>Math.random()-0.5).length)"),
        "6"
    );
}

#[test]
fn sort_array_likes_and_big() {
    assert_eq!(
        one("var o={0:'b',1:'a',length:2}; Array.prototype.sort.call(o); console.log(o[0],o[1])"),
        "a b"
    );
    assert_eq!(one("var a=[]; for(var i=0;i<50000;i++) a.push((i*7919)%50000); a.sort((x,y)=>x-y); var ok=true; for(var i=0;i<50000;i++) if(a[i]!==i) ok=false; console.log(ok)"), "true");
}

// Array.prototype / String.prototype spec-order fixes (expectations match Node 22).
#[test]
fn search_methods_coerce_from_index_through_user_code() {
    // an object fromIndex runs ToNumber (and may throw) before the search
    assert_eq!(one("try { [0, true].indexOf(true, { toString() { return {}; }, valueOf() { return {}; } }); } catch (e) { console.log(e.constructor.name); }"), "TypeError");
    assert_eq!(one("console.log([1, 2, 1].lastIndexOf(2, undefined), [1, 2, 1].lastIndexOf(1), [1, 2, 1].lastIndexOf(1, undefined));"), "-1 2 0");
    // an accessor that defines a later element is seen by indexOf
    assert_eq!(one("var a = [0, , 2]; Object.defineProperty(a, '0', { get() { Object.defineProperty(a, '1', { get() { return 1; }, configurable: true }); return 0; }, configurable: true }); console.log(a.indexOf(1));"), "1");
}

#[test]
fn array_index_setter_on_the_prototype_runs_for_absent_elements() {
    assert_eq!(
        one("var n = 0; Object.defineProperty(Array.prototype, '0', { set(v) { n++; }, configurable: true }); var a = []; a.push(1); var b = []; b[0] = 1; console.log(n, a.hasOwnProperty(0), b.hasOwnProperty(0), a.length);"),
        "2 false false 1"
    );
    assert_eq!(
        one("var c = []; Object.defineProperty(Array.prototype, '0', { set(v) { Object.freeze(c); }, configurable: true }); try { c.push(1); } catch (e) { console.log(e.constructor.name, c.length); }"),
        "TypeError 0"
    );
}

#[test]
fn join_slice_and_tostring_read_holes_through_the_prototype() {
    assert_eq!(one("Array.prototype[1] = 1; var x = [0]; x.length = 2; console.log(x.join(), x.toString(), x.slice().hasOwnProperty(1));"), "0,1 0,1 true");
    assert_eq!(one("console.log(Array.prototype.toString.call(true), Array.prototype.toString.call({ join: 1 }));"), "[object Boolean] [object Object]");
    assert_eq!(
        one("console.log(Array.prototype.slice.call({ length: 3, 0: 'a' }).hasOwnProperty(1));"),
        "false"
    );
}

#[test]
fn copy_within_coerces_its_arguments() {
    assert_eq!(one("console.log([0, 1, 2, 3].copyWithin(1, 0, true).join(), [0, 1, 2, 3].copyWithin(1, 0, '-2').join(), [0, 1, 2, 3].copyWithin(1, 0, null).join());"), "0,0,2,3 0,0,1,3 0,1,2,3");
    assert_eq!(
        one("console.log(Array.prototype.copyWithin.call(true) instanceof Boolean);"),
        "true"
    );
}

#[test]
fn array_length_definition_coerces_twice_before_checks() {
    assert_eq!(one("try { Object.defineProperty([], 'length', { value: -1, configurable: true }); } catch (e) { console.log(e.constructor.name); }"), "RangeError");
    assert_eq!(
        one("var arr = [1, 2]; var calls = 0; var len = { valueOf() { calls++; if (calls !== 1) Object.defineProperty(arr, 'length', { writable: false }); return arr.length; } }; try { Object.defineProperty(arr, 'length', { value: len, writable: true }); } catch (e) { console.log(e.constructor.name, calls); }"),
        "TypeError 2"
    );
}

#[test]
fn string_prototype_is_a_string_object_and_string_objects_keep_their_keys() {
    assert_eq!(one("console.log(Object.prototype.toString.call(String.prototype), String.prototype.valueOf() === '', String.prototype.length);"), "[object String] true 0");
    assert_eq!(one("var s = new String('abc'); console.log(delete s.length, delete s[0], s.hasOwnProperty('length'));"), "false false true");
}

#[test]
fn string_search_methods_honour_regexp_symbol_overrides() {
    assert_eq!(
        one("var orig = RegExp.prototype[Symbol.search]; RegExp.prototype[Symbol.search] = function () { return 'hooked ' + this.source; }; try { console.log('target'.search('abc')); } finally { RegExp.prototype[Symbol.search] = orig; }"),
        "hooked abc"
    );
    assert_eq!(
        one("var re = /./g; Object.defineProperty(re, Symbol.replace, { value: undefined }); console.log('--- /./g --- /a/g ---'.replaceAll(re, 'X'));"),
        "--- X --- /a/g ---"
    );
    assert_eq!(
        one("class RE extends RegExp { [Symbol.replace](...a) { return 'subclass'; } } console.log('abc'.replaceAll(new RE('b', 'g'), 'z'));"),
        "subclass"
    );
    assert_eq!(
        one("console.log('o\\u0308'.localeCompare('\\u00f6'));"),
        "0"
    );
}

#[test]
fn huge_array_like_lengths_and_string_object_receivers() {
    assert_eq!(
        one("var a = { 9007199254740989: 'x', 9007199254740990: 'y', length: 2 ** 53 + 2 }; console.log(JSON.stringify(Array.prototype.slice.call(a, 9007199254740989)));"),
        "[\"x\",\"y\"]"
    );
    assert_eq!(
        one("var p = new Proxy([], { get(t, k) { return k === 'length' ? 2 ** 32 : t[k]; } }); try { Array.prototype.splice.call(p, 0); } catch (e) { console.log(e.constructor.name); }"),
        "RangeError"
    );
    assert_eq!(
        one("var s = new String('Leo'); var re = /./g; Object.defineProperty(re, Symbol.replace, { value(O) { return O === s; } }); console.log(s.replaceAll(re, 'x'));"),
        "true"
    );
}

#[test]
fn sort_scratch_arrays_ignore_prototype_index_accessors_and_nonunicode_regex_sees_units() {
    assert_eq!(
        one("var logs = []; Object.defineProperty(Object.prototype, '2', { get() { logs.push('get'); return 4; }, set(v) { logs.push('set ' + v); }, configurable: true }); var a = [undefined, 3, , 2, undefined, , 1]; a.sort(); console.log(logs.join(), a[0], a[1], a[3], a[4]);"),
        "get,set 3 1 2 4 undefined"
    );
    assert_eq!(one("console.log('\\u{20BB7}a'.match(/./g).length, '\\u{20BB7}a'.match(/./gu).length, new RegExp('\\u{20BB7}').test('x\\u{20BB7}'));"), "3 2 true");
}

#[test]
fn nonunicode_lone_surrogate_escapes_match_halves_of_astral_text() {
    assert_eq!(
        one("var t = '\\u{20BB7}'; console.log(/\\uD842/.test(t), /\\uDFB7/.test(t), /[\\uD800-\\uDBFF]/.test(t), t.match(/\\uD842(.)/)[1] === '\\uDFB7', /\\uD842/.test('\\uD842'), /\\uD842/u.test(t));"),
        "true true true true true false"
    );
}

#[test]
fn nonunicode_surrogate_pair_escapes_are_two_units() {
    // the escaped pair names the astral character's two halves (the same in debug and release builds)
    assert_eq!(
        one("var t = '\\u{20BB7}'; console.log(/^\\uD842\\uDFB7$/.test(t), /\\uD842\\uDFB7/.test(t), /^\\uD842\\uDFB7$/.test('\\uD842\\uDFB7'), /^\\u{20BB7}$/u.test(t));"),
        "true true true true"
    );
}

#[test]
fn promise_combinator_result_arrays_do_not_invoke_prototype_setters() {
    let mut it = Interp::new();
    it.run(
        "var called = 0; Object.defineProperty(Array.prototype, '0', { set(v) { called++; }, configurable: true });\
         Promise.all([1, 2]).then(function (v) { console.log(called, v.length, v[1]); });",
    )
    .expect("runs");
    it.run_event_loop().expect("loop");
    assert_eq!(it.out.join("|"), "0 2 2");
}

#[test]
fn string_prototype_lists_length_once() {
    assert_eq!(
        one("var n = Object.getOwnPropertyNames(String.prototype); console.log(n.filter(function (k) { return k === 'length'; }).length, n[0], Reflect.ownKeys(String.prototype).length === new Set(Reflect.ownKeys(String.prototype)).size);"),
        "1 length true"
    );
}
