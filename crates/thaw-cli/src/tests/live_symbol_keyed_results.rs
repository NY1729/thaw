fn build_and_run_live_symbol_result_program(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("thaw-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let _ = std::fs::remove_dir_all(dir);
    String::from_utf8_lossy(&result.stdout).into_owned()
}

/// An engine object with a symbol-keyed property (`Intl.Segmenter`'s `Segments`, `matchAll`'s iterator) returned to
/// compiled code through an untyped method call stays live, so `for...of`, spread, `Array.from` and its own methods work.
#[test]
fn engine_results_with_symbol_keyed_properties_stay_iterable() {
    let source = r#"function main(): void {
  const seg: any = new Intl.Segmenter('en', { granularity: 'word' });
  const s: any = seg.segment('hi there');
  const parts: string[] = [];
  for (const x of s) parts.push(x.segment + (x.isWordLike ? '!' : ''));
  console.log(parts.join('|'));
  console.log(Array.from(s, (x: any) => x.segment).join('|'));
  console.log([...s].length, typeof s[Symbol.iterator], s.containing(3).segment);
  const g: any = new Intl.Segmenter('en').segment('áb');
  console.log([...g].map((x: any) => x.segment.length).join(','));
  const m: any = 'a1b2'.matchAll(/\d/g);
  console.log([...m].map((x: any) => x[0]).join(','));
}
"#;
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        build_and_run_live_symbol_result_program("live_symbol_results", source),
        "hi!| |there!\nhi| |there\n3 function there\n2,1\n1,2\n"
    );
}
