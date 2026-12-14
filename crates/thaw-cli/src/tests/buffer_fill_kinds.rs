#[test]
fn thaw_js_buffer_fill_kinds_match_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_fill-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"function main(): void {
  const body = `
    const out = [];
    const show = (b) => out.push(b.length + ':' + b.toString('hex'));
    show(Buffer.alloc(10, 7));
    show(Buffer.alloc(10, 'ab'));
    show(Buffer.alloc(11, 'abc'));
    show(Buffer.alloc(9, 'ff00', 'hex'));
    show(Buffer.alloc(8, 'YWJj', 'base64'));
    show(Buffer.alloc(7, 'é'));
    show(Buffer.alloc(7, 'é', 'latin1'));
    show(Buffer.alloc(10, Buffer.from([1, 2, 3])));
    show(Buffer.alloc(10, new Uint8Array([9, 8])));
    show(Buffer.alloc(5, 300));
    show(Buffer.alloc(5, -1));
    show(Buffer.alloc(5, 3.9));
    show(Buffer.alloc(4, ''));
    show(Buffer.alloc(0, 5));
    show(Buffer.alloc(3, 'abcdef'));
    show(Buffer.alloc(1, 'abc'));
    const b = Buffer.alloc(12, 1);
    b.fill('xy', 3, 9); show(b);
    b.fill(0xab, 10); show(b);
    b.fill(Buffer.from([5, 6, 7]), 0, 7); show(b);
    b.fill('zz', 'utf8'); show(b);
    b.fill(9, 5, 5); show(b);
    b.fill(2, 8, 4); show(b);
    const big = Buffer.alloc(100003, 'abc');
    let ok = true;
    for (let i = 0; i < big.length; i++) if (big[i] !== 'abc'.charCodeAt(i % 3)) { ok = false; break; }
    out.push('big ' + big.length + ' ' + ok);
    const sub = Buffer.alloc(20, 1).subarray(5, 15);
    sub.fill('pq'); show(sub);
    return out.join('\\n');
  `;
  const f: any = new Function(body);
  console.log(f());
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"10:07070707070707070707
10:61626162616261626162
11:6162636162636162636162
9:ff00ff00ff00ff00ff
8:6162636162636162
7:c3a9c3a9c3a9c3
7:e9e9e9e9e9e9e9
10:01020301020301020301
10:09080908090809080908
5:2c2c2c2c2c
5:ffffffffff
5:0303030303
4:00000000
0:
3:616263
1:61
12:010101787978797879010101
12:01010178797879787901abab
12:05060705060705787901abab
12:7a7a7a7a7a7a7a7a7a7a7a7a
12:7a7a7a7a7a7a7a7a7a7a7a7a
12:7a7a7a7a7a7a7a7a7a7a7a7a
big 100003 true
10:70717071707170717071
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
