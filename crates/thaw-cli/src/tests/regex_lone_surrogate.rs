#[test]
fn regex_lone_surrogate_escapes_match_lone_surrogate_text() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-regex_lone_surrogate-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const s = "a\uD800b";
  const d = "a\uDC00b";
  const pair = "a😀b";
  console.log([/\uD800/.test(s), /[\uD800]/.test(s), new RegExp("\uD800").test(s), /\uD800/u.test(s), /\uDC00/.test(d), /[\uD800-\uDBFF]/.test(s), /\uD83D/.test(pair), /😀/.test(pair), /\u{D800}/u.test(s)].join());
  console.log([/\uD83D/u.test(pair), /\uDE00/u.test(pair), /😀/u.test(pair), /^.$/u.test("\uD800"), /^.$/.test("\uD800"), /[^\uD800]/.test("\uD800")].join());
  console.log([s.search(/\uD800/), s.replace(/\uD800/, "-").length, s.split(/\uD800/).length, /(\uD800)b/.exec(s)?.index, /\uD800/.exec(s)?.[0].length, "x\uD800\uD800y".match(/\uD800/g)?.length].join());
  console.log([/\p{L}/u.test("\uD800"), /\P{L}/u.test("\uD800"), /^\uD800$/.test("\uD800"), /\uD800/i.test(s)].join());
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"true,true,true,true,true,true,true,true,true
false,false,true,true,true,false
1,3,2,1,1,2
false,true,true,true
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
