#[test]
fn update_and_compound_assignment_on_a_live_host_number_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-js_value_update-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import zlib from 'zlib';
const t = (n: string, f: () => any) => { try { console.log(n, JSON.stringify(f())); } catch (e: any) { console.log(n, 'ERR', e.message); } };
t('js ++', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; q++; return q; });
t('js post', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; const r = q++; return [r, q]; });
t('js pre', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; const r = ++q; return [r, q]; });
t('js --', () => { let q = zlib.constants.BROTLI_MAX_QUALITY; q--; return q; });
t('js +=', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; q += 2; return q; });
t('js -=', () => { let q = zlib.constants.BROTLI_MAX_QUALITY; q -= 3; return q; });
t('js *=', () => { let q = zlib.constants.BROTLI_MAX_QUALITY; q *= 2; return q; });
t('js **=', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; q **= 2; return q; });
t('js ++ in obj', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; q++; return { a: q }; });
t('js ++ twice', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; q++; q++; return q; });
t('js ++ to fn', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; q++; return zlib.brotliCompressSync('aaaa', { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: q } }).length; });
t('js += to fn', () => { let q = zlib.constants.BROTLI_MIN_QUALITY; q += 1; return zlib.brotliCompressSync('aaaa', { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: q } }).length; });
t('js loop', () => { let n = 0; for (let q = zlib.constants.BROTLI_MIN_QUALITY; q <= 3; q++) n += zlib.brotliCompressSync('aaaaaaaa', { params: { [zlib.constants.BROTLI_PARAM_QUALITY]: q } }).length > 0 ? 1 : 0; return n; });
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "js ++ 1\njs post [0,1]\njs pre [1,1]\njs -- 10\njs += 2\njs -= 8\njs *= 22\njs **= 0\njs ++ in obj {\"a\":1}\njs ++ twice 2\njs ++ to fn 8\njs += to fn 8\njs loop 4\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}
