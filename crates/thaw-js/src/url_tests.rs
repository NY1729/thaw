//! `URL` and `URLSearchParams` under `util.inspect` (`Symbol.for('nodejs.util.inspect.custom')`): the
//! console.log text, nested values and the depth/breakLength options match Node 22 (expectations recorded
//! from `node --experimental-strip-types` on the same sources; each output line is one `it.out` entry).

use super::*;

/// Run `src` and return the console.log lines joined with `|` (or the uncaught error text).
fn one(src: &str) -> String {
    let mut it = Interp::new();
    match it.run(src) {
        Ok(_) => std::mem::take(&mut it.out).join("|"),
        Err(Ctl::Throw(v)) => format!("Uncaught {}", it.to_str(&v)),
        Err(_) => "stray completion".into(),
    }
}

#[test]
fn url_and_search_params_console_log_match_node() {
    assert_eq!(
        one(
            r#"console.log(new URL("https://user:pw@example.com:8080/p/a/t/h?query=string&a=1&a=2#hash"))"#
        ),
        [
            "URL {",
            "  href: 'https://user:pw@example.com:8080/p/a/t/h?query=string&a=1&a=2#hash',",
            "  origin: 'https://example.com:8080',",
            "  protocol: 'https:',",
            "  username: 'user',",
            "  password: 'pw',",
            "  host: 'example.com:8080',",
            "  hostname: 'example.com',",
            "  port: '8080',",
            "  pathname: '/p/a/t/h',",
            "  search: '?query=string&a=1&a=2',",
            "  searchParams: URLSearchParams { 'query' => 'string', 'a' => '1', 'a' => '2' },",
            "  hash: '#hash'",
            "}",
        ]
        .join("|")
    );
    assert_eq!(
        one(r#"console.log(new URLSearchParams("a=1&b=2"), new URLSearchParams(""))"#),
        "URLSearchParams { 'a' => '1', 'b' => '2' } URLSearchParams {}"
    );
    assert_eq!(
        one(r#"console.log(new URLSearchParams("a=it's&b=\"x\"&c=%0A"))"#),
        r#"URLSearchParams { 'a' => "it's", 'b' => '"x"', 'c' => '\n' }"#
    );
}

#[test]
fn search_params_nested_in_an_object_match_node() {
    assert_eq!(
        one(r#"console.log({ p: new URLSearchParams("a=1&b=2") })"#),
        "{ p: URLSearchParams { 'a' => '1', 'b' => '2' } }"
    );
}

#[test]
fn url_and_search_params_custom_inspect_honour_depth_and_break_length() {
    assert_eq!(
        one(r#"const u = new URL("http://a/b?x=1#h"), p = new URLSearchParams("a=1&b=2"), s = Symbol.for("nodejs.util.inspect.custom");
console.log(u[s](0, { depth: 0 }));
console.log(u[s](1, { depth: 1 }));
console.log(p[s](-1, { stylize: (t) => t }));
console.log(p[s](1, { breakLength: 10 }));
console.log(p[s](2, { breakLength: 80 }));"#),
        [
            "URL {|  href: 'http://a/b?x=1#h',|  origin: 'http://a',|  protocol: 'http:',|  username: '',|  password: '',|  host: 'a',|  hostname: 'a',|  port: '',|  pathname: '/b',|  search: '?x=1',|  searchParams: [Object],|  hash: '#h'|}",
            "URL {|  href: 'http://a/b?x=1#h',|  origin: 'http://a',|  protocol: 'http:',|  username: '',|  password: '',|  host: 'a',|  hostname: 'a',|  port: '',|  pathname: '/b',|  search: '?x=1',|  searchParams: URLSearchParams { 'x' => '1' },|  hash: '#h'|}",
            "[Object]",
            "URLSearchParams {|  'a' => '1',|  'b' => '2' }",
            "URLSearchParams { 'a' => '1', 'b' => '2' }",
        ]
        .join("|")
    );
}

#[test]
fn search_params_brand_checks_run_before_argument_checks() {
    assert_eq!(
        one(r#"
var sp = new URLSearchParams();
var it = sp.keys();
var out = [];
function t(f) { try { f(); out.push('no throw'); } catch (e) { out.push(e.code + ':' + e.message); } }
t(function () { sp.get.call(undefined); });
t(function () { sp.get(); });
t(function () { sp.forEach.call(undefined); });
t(function () { it.next.call(undefined); });
t(function () { sp.toString.call({}); });
out.push(Object.prototype.toString.call(new URL('http://a/')));
out.push(Object.prototype.toString.call(sp), Object.prototype.toString.call(it));
console.log(out.join('|'));
"#),
        [
            "ERR_INVALID_THIS:Value of \"this\" must be of type URLSearchParams",
            "ERR_MISSING_ARGS:The \"name\" argument must be specified",
            "ERR_INVALID_THIS:Value of \"this\" must be of type URLSearchParams",
            "ERR_INVALID_THIS:Value of \"this\" must be of type URLSearchParamsIterator",
            "ERR_INVALID_THIS:Value of \"this\" must be of type URLSearchParams",
            "[object URL]",
            "[object URLSearchParams]",
            "[object URLSearchParams Iterator]",
        ]
        .join("|")
    );
}

#[test]
fn url_members_reject_a_foreign_receiver_with_node_messages() {
    assert_eq!(
        one(r#"
var P = URL.prototype, out = [];
function t(f) { try { f(); out.push('no throw'); } catch (e) { out.push(e.message); } }
function d(k) { return Object.getOwnPropertyDescriptor(P, k); }
t(function () { P.toString.call({}); });
t(function () { P.toJSON.call(1); });
t(function () { d('href').get.call({}); });
t(function () { d('href').set.call({}, 'http://a/'); });
t(function () { d('pathname').get.call({}); });
t(function () { d('searchParams').get.call({}); });
t(function () { P.toString.call(new URL('http://a/')); });
console.log(out.join('|'));
"#),
        [
            "Receiver must be an instance of class URL",
            "Receiver must be an instance of class URL",
            "Receiver must be an instance of class URL",
            "Cannot read private member #context from an object whose class did not declare it",
            "Cannot read private member #context from an object whose class did not declare it",
            "Cannot read private member #searchParams from an object whose class did not declare it",
            "no throw",
        ]
        .join("|")
    );
}

#[test]
fn url_parse_follows_whatwg_for_hosts_paths_and_failures() {
    assert_eq!(
        one(r#"
        const h = (s, b) => new URL(s, b).href;
        console.log(h('http://[2001:DB8:0:0:0:0:0:1]/'), h('http://EXAMPLE.com/a/../b'), h('http://m\u00fcnchen.de/'));
        console.log(h('file:///C:/a/../b'), h('../x', 'http://a/b/c/d'), h('http://0x7f.1/'), h('data:text/plain,hi'));
        console.log(h('//h/p', 'https://a/'), h('?q', 'http://a/p?o#f'), h('foo://h'), h('HTTP://a:80/'));
        try { new URL('not a url'); } catch (e) { console.log(e.code, e.input, e.message); }
        try { new URL('/x', 'bad'); } catch (e) { console.log(e.code, e.input); }
        "#),
        [
            "http://[2001:db8::1]/ http://example.com/b http://xn--mnchen-3ya.de/",
            "file:///C:/b http://a/b/x http://127.0.0.1/ data:text/plain,hi",
            "https://h/p http://a/p?q foo://h http://a/",
            "ERR_INVALID_URL not a url Invalid URL",
            "ERR_INVALID_URL /x",
        ]
        .join("|")
    );
}
