#[test]
fn buffer_write_takes_a_dynamic_string_in_the_offset_slot_as_the_encoding() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_write_takes_a_dynamic_string_in_the_offset_slot_as_the_encoding-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const e: any = 'hex';
const h: any = 'hex';
const bad: any = 'bogus';
const show = (label: string, f: () => any) => { try { const r = f(); console.log(label, typeof r === 'object' && r !== null ? JSON.stringify(r) : r); } catch (err: any) { console.log(label, 'THROW', err.name, err.code); } };
show('write(s,anyEnc)', () => { const b = Buffer.alloc(8); const n = b.write('6162', e); return [n, b.toString('hex')]; });
show('write(s,bad)', () => { const b = Buffer.alloc(8); const n = b.write('6162', bad); return [n, b.toString('hex')]; });
show('write(s,num)', () => { const n2: any = 2; const b = Buffer.alloc(8); const n = b.write('ab', n2); return [n, b.toString('hex')]; });
show('write(s,num,len)', () => { const n2: any = 2; const b = Buffer.alloc(8); const n = b.write('abc', n2, 1); return [n, b.toString('hex')]; });
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"
write(s,anyEnc) [2,"6162000000000000"]
write(s,bad) THROW TypeError ERR_UNKNOWN_ENCODING
write(s,num) [2,"0000616200000000"]
write(s,num,len) [1,"0000610000000000"]
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected.trim_start_matches('\n'));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn increment_of_dynamic_values_follows_to_numeric_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-increment_of_dynamic_values_follows_to_numeric_like_node-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const show = (label: string, f: () => any) => { try { const r = f(); console.log(label, typeof r, String(r)); } catch (err: any) { console.log(label, 'THROW', err.name); } };
const mk = (v: any): any => v;
show('bigint++', () => { let q: any = mk(10n); q++; return q; });
show('bigint post', () => { let q: any = mk(10n); const r = q++; return [typeof r, String(r), typeof q, String(q)].join(' '); });
show('bigint --', () => { let q: any = mk(10n); --q; return q; });
show('bigint +=', () => { let q: any = mk(10n); q += 5n; return q; });
show('valueOf++', () => { let q: any = mk({ valueOf() { return 41; } }); q++; return q; });
show('valueOf post', () => { let q: any = mk({ valueOf() { return 41; } }); const r = q++; return [typeof r, String(r), typeof q, String(q)].join(' '); });
show('str++', () => { let q: any = mk('5'); q++; return q; });
show('null++', () => { let q: any = mk(null); q++; return q; });
show('undef++', () => { let q: any = mk(undefined); q++; return q; });
show('bool++', () => { let q: any = mk(true); q++; return q; });
show('bigint+num', () => { let q: any = mk(10n); q += 1; return q; });
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"
bigint++ bigint 11
bigint post string bigint 10 bigint 11
bigint -- bigint 9
bigint += bigint 15
valueOf++ number 42
valueOf post string number 41 number 42
str++ number 6
null++ number 1
undef++ number NaN
bool++ number 2
bigint+num THROW TypeError
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected.trim_start_matches('\n'));
    let _ = std::fs::remove_dir_all(dir);
}
