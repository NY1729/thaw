//! Natives behind the node:http server shim (`web/http_native.rs`): each answers like the script it replaces,
//! or `null` so the shim keeps its script path.
use super::*;

fn json(it: &mut Interp, src: &str) -> String {
    let v = match it.run(&format!("JSON.stringify({src})")) {
        Ok(v) => v,
        Err(_) => panic!("threw: {src}"),
    };
    it.to_str(&v).to_string()
}

#[test]
fn parse_head_matches_the_script_parse_and_defers_unusual_input() {
    let mut it = Interp::new();
    assert_eq!(
        json(
            &mut it,
            "__thaw_http_parse_head('GET /a?b=1 HTTP/1.1\\r\\nHost: x\\r\\nCookie: a=1\\r\\ncookie:  b=2 \\r\\nX-A: 1\\r\\nx-a: 2\\r\\nbad line')"
        ),
        r#"["GET","/a?b=1","1.1",["Host","x","Cookie","a=1","cookie","b=2","X-A","1","x-a","2"],{"host":"x","cookie":"a=1; b=2","x-a":"1, 2"},{"host":["x"],"cookie":["a=1","b=2"],"x-a":["1","2"]}]"#
    );
    for deferred in [
        "'GET / HTTP/1.1\\r\\n__proto__: x'",
        "'GET / HTTP/1.1\\r\\n7: x'",
        "'GET / HTTP/1.1\\r\\nA: caf\\u00e9'",
        "'GET /  HTTP/1.1\\r\\n'",
        "' GET / HTTP/1.1'",
        "'GET / HTTP/1.x'",
        "'GET /'",
        "5",
    ] {
        assert_eq!(json(&mut it, &format!("__thaw_http_parse_head({deferred})")), "null", "{deferred}");
    }
}

#[test]
fn token_value_and_head_helpers_match_their_script_forms() {
    let mut it = Interp::new();
    assert_eq!(
        json(
            &mut it,
            "['a-B_1','',' x','a b','é'].map(__thaw_http_token)"
        ),
        "[true,false,false,false,false]"
    );
    assert_eq!(
        json(
            &mut it,
            "['ok\\t x~','\\u0080\\u00ff','\\u0100','a\\nb','\\u007f'].map(__thaw_http_value_ok)"
        ),
        "[true,true,false,false,false]"
    );
    assert_eq!(
        json(
            &mut it,
            "(function () { var m = Object.create(null), n = Object.create(null); m['content-type'] = 'a/b'; n['content-type'] = 'Content-Type'; m['set-cookie'] = ['x=1', 'y=2']; n['set-cookie'] = 'Set-Cookie'; m.num = 7; n.num = 'Num'; return [__thaw_http_head(200, 'OK', m, n), __thaw_http_head(404, '', Object.create(null), Object.create(null)), __thaw_http_has(m, 'CONTENT-type'), __thaw_http_has(m, 'x'), __thaw_http_has(null, 'x')]; })()"
        ),
        r#"["HTTP/1.1 200 OK\r\nContent-Type: a/b\r\nSet-Cookie: x=1\r\nSet-Cookie: y=2\r\nNum: 7\r\n\r\n","HTTP/1.1 404 \r\n\r\n\r\n",true,false,false]"#
    );
}
