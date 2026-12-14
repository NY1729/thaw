#[test]
fn regex_exec_cache_keeps_matching_across_recycled_patterns_and_subjects() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-regex_exec_cache-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // exec/test/search/match/matchAll/replace/split with captures, named groups, sticky and global lastIndex,
    // astral and non-ASCII text, and thousands of short-lived patterns and subjects at recycled arena addresses.
    let source = r#"function show(label: string, value: unknown): void { console.log(label, JSON.stringify(value)); }
function main(): void {
  // exec: captures, index, input, groups, named, nonparticipating
  const re1 = /(\d+)-(\w+)/;
  for (let i = 0; i < 5; i++) {
    const m = re1.exec("id " + i + "-abc" + i);
    show("e" + i, m === null ? null : [m[0], m[1], m[2], m.index, m.input]);
  }
  show("nomatch", re1.exec("none"));
  const named = /(?<year>\d{4})-(?<mon>\d\d)(x)?/.exec("on 2024-05 ok");
  show("named", named && [named[0], named[1], named[2], named[3] === undefined, named.groups && named.groups.year, named.groups && named.groups.mon]);
  // many distinct patterns at recycled addresses
  let acc = 0;
  for (let i = 0; i < 300; i++) {
    const p = new RegExp("a" + (i % 7) + "+|b" + (i % 5) + "(c)?", i % 2 ? "i" : "");
    const subj = "xxA" + (i % 7) + "a" + (i % 7) + " b" + (i % 5) + "c " + "z".repeat(i % 90);
    const m = p.exec(subj);
    acc += m === null ? -1 : m.index * 3 + m[0].length + (m[1] ? 1000 : 0);
    acc += p.test(subj) ? 1 : 0;
    acc += subj.search(p);
  }
  show("many", acc);
  // sticky / global lastIndex
  const g = /o/g;
  const gs: number[] = [];
  let mm: RegExpExecArray | null;
  while ((mm = g.exec("foo boo zoo")) !== null) gs.push(mm.index, g.lastIndex);
  show("global", gs);
  const y = /o/y;
  y.lastIndex = 1;
  show("sticky1", [y.exec("foo")?.index, y.lastIndex]);
  y.lastIndex = 0;
  show("sticky0", [y.exec("foo")?.index, y.lastIndex]);
  const g2 = /a/g; g2.lastIndex = 99;
  show("pastend", [g2.exec("aaa"), g2.lastIndex]);
  // unicode: astral, lone surrogates, non-ASCII subjects and patterns
  const u = /(.)(\p{L}+)/u.exec("x \u{1F600}éè z");
  show("uni", u && [u[0], u[1], u[2], u.index]);
  show("astralDot", [/^.$/.test("\u{1F600}"), /^.$/u.test("\u{1F600}"), "\u{1F600}".length]);
  const lone = "a\uD800b";
  show("lone", [lone.search(/b/), /a/.exec(lone)?.index]);
  show("astralU", [/\u{1F600}/u.exec("x\u{1F600}")?.index]);
  show("bigU", "ééx".replace(/x/, "y"));
  const nonAsciiPat = /é+(\w)/.exec("cafééz");
  show("nonAsciiPat", nonAsciiPat && [nonAsciiPat[0], nonAsciiPat[1], nonAsciiPat.index]);
  // match / matchAll / replace / split / test
  show("match", "a1b22c333".match(/\d+/g));
  show("matchOne", "a1b22".match(/(\d)(\d)?/));
  show("matchAll", Array.from("a1b22".matchAll(/(\d)/g), (x) => [x[0], x[1], x.index]));
  show("replace", "a1b22".replace(/(\d)/g, "<$1>"));
  show("replaceFn", "a1b22".replace(/\d+/g, (d: string) => String(d.length)));
  show("split", "a, b,c ,d".split(/\s*,\s*/));
  show("test", [/^a/.test("abc"), /^a/.test("bac")]);
  // long subject, repeated subject, subject mutated by concatenation between calls
  let s = "k".repeat(100) + "7";
  const dig = /\d/;
  const out: number[] = [];
  for (let i = 0; i < 4; i++) { out.push(dig.exec(s)!.index); s = s + "k"; s = "n" + s; }
  show("grow", out);
  const long = ("ab".repeat(40) + "-") .repeat(3);
  show("long", [/-/.exec(long)!.index, long.search(/-ab/), long.split("b-").length]);
  // arena churn: many distinct patterns/subjects built and dropped, so addresses are recycled
  let churn = 0;
  for (let i = 0; i < 6000; i++) {
    const p = new RegExp("(" + String.fromCharCode(97 + (i % 26)) + "{" + (1 + (i % 3)) + "})(\\d*)");
    const subj = "-".repeat(i % 40) + String.fromCharCode(97 + ((i * 7) % 26)).repeat(1 + (i % 4)) + (i % 13);
    const m = p.exec(subj);
    churn += m === null ? 1 : m.index + m[1].length * 10 + m[2].length * 100;
  }
  show("churn", churn);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    for sweep in ["0", "1"] {
        let result = Command::new(&output).env("THAW_ARENA_CHECK_SWEEP", sweep).env("THAW_CHECK_STRCACHE", sweep).output().unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        // Expected output produced by Node 22 running the same program.
        let expected = r#"e0 ["0-abc0","0","abc0",3,"id 0-abc0"]
e1 ["1-abc1","1","abc1",3,"id 1-abc1"]
e2 ["2-abc2","2","abc2",3,"id 2-abc2"]
e3 ["3-abc3","3","abc3",3,"id 3-abc3"]
e4 ["4-abc4","4","abc4",3,"id 4-abc4"]
nomatch null
named ["2024-05","2024","05",true,"2024","05"]
many 4500
global [1,2,2,3,5,6,6,7,9,10,10,11]
sticky1 [1,2]
sticky0 [null,0]
pastend [null,0]
uni ["😀éè","😀","éè",2]
astralDot [false,true,2]
lone [2,0]
astralU [1]
bigU "ééy"
nonAsciiPat ["ééz","z",3]
match ["1","22","333"]
matchOne ["1","1",null]
matchAll [["1","1",1],["2","2",3],["2","2",4]]
replace "a<1>b<2><2>"
replaceFn "a1b2"
split ["a","b","c","d"]
test [true,false]
grow [100,101,102,103]
long [80,80,4]
churn 30472
"#;
        assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    }
    let _ = std::fs::remove_dir_all(dir);
}
