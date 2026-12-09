//! A backreference to a name shared by several capture groups uses the group that matched.
use super::*;

fn run(src: &str) -> String {
    let mut it = Interp::new();
    let v = it.run_sloppy(src).expect("runs");
    it.to_str(&v).to_string()
}

#[test]
fn named_backreference_uses_the_participating_duplicate_group() {
    let src = "var o = [];\
        o.push(JSON.stringify(/(?:(?<x>a)|(?<x>b))\\k<x>/.exec('bb')), JSON.stringify(/(?:(?<x>a)|(?<x>b))\\k<x>/.exec('aa')));\
        o.push(/(?:(?<x>a)|(?<x>b))\\k<x>/.exec('abab'), /^(?:(?<a>x)|(?<a>y)|z)\\k<a>$/.test('zz'), /^(?:(?<a>x)|(?<a>y)|z)\\k<a>$/.test('z'));\
        var m = /(?:(?:(?<x>a)|(?<x>b))\\k<x>){2}/.exec('aabb'); o.push(m[0], m.groups.x);\
        o.push(/(?:(?<x>a)|(?<x>B))\\k<x>/i.test('bB'));\
        o.join('|')";
    assert_eq!(
        run(src),
        "[\"bb\",null,\"b\"]|[\"aa\",\"a\",null]||false|true|aabb|b|true"
    );
}
