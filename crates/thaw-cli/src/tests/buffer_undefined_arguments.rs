#[test]
fn buffer_methods_treat_run_time_undefined_arguments_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-buffer_undefined_arguments-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"const u: any = undefined;
const show = (label: string, f: () => any) => { try { const r = f(); console.log(label, typeof r === 'object' && r !== null ? JSON.stringify(r) : r); } catch (e: any) { console.log(label, 'THROW', e.name, e.code); } };
const mk = () => Buffer.from('hello world');
show('write(str,u)', () => { const b = Buffer.alloc(8); const n = b.write('abc', u); return [n, b.toString('hex')]; });
show('write(str,u,u)', () => { const b = Buffer.alloc(8); const n = b.write('abc', u, u); return [n, b.toString('hex')]; });
show('write(str,u,u,u)', () => { const b = Buffer.alloc(8); const n = b.write('abc', u, u, u); return [n, b.toString('hex')]; });
show('write(str,2,u)', () => { const b = Buffer.alloc(8); const n = b.write('abc', 2, u); return [n, b.toString('hex')]; });
show('write(str,2,u,u)', () => { const b = Buffer.alloc(8); const n = b.write('abc', 2, u, u); return [n, b.toString('hex')]; });
show('write(str,2,2,u)', () => { const b = Buffer.alloc(8); const n = b.write('abc', 2, 2, u); return [n, b.toString('hex')]; });
show('write(str,u,u,hex)', () => { const b = Buffer.alloc(8); const n = b.write('6162', u, u, 'hex'); return [n, b.toString('hex')]; });
show('write(str,enc)', () => { const b = Buffer.alloc(8); const n = b.write('6162', 'hex'); return [n, b.toString('hex')]; });
show('fill(v,u)', () => { const b = mk(); return b.fill('x', u).toString(); });
show('fill(v,u,u)', () => { const b = mk(); return b.fill('x', u, u).toString(); });
show('fill(v,2,u)', () => { const b = mk(); return b.fill('x', 2, u).toString(); });
show('fill(v,u,3)', () => { const b = mk(); return b.fill('x', u, 3).toString(); });
show('fill(v,u,u,u)', () => { const b = mk(); return b.fill('x', u, u, u).toString(); });
show('slice(u,u)', () => { const b = mk(); return b.slice(u, u).toString(); });
show('slice(u,3)', () => { const b = mk(); return b.slice(u, 3).toString(); });
show('slice(2,u)', () => { const b = mk(); return b.slice(2, u).toString(); });
show('subarray(u,u)', () => { const b = mk(); return b.subarray(u, u).toString(); });
show('subarray(u,3)', () => { const b = mk(); return b.subarray(u, 3).toString(); });
show('subarray(2,u)', () => { const b = mk(); return b.subarray(2, u).toString(); });
show('indexOf(v,u)', () => { const b = mk(); return b.indexOf('o', u); });
show('indexOf(v,u,u)', () => { const b = mk(); return b.indexOf('o', u, u); });
show('indexOf(v,5,u)', () => { const b = mk(); return b.indexOf('o', 5, u); });
show('lastIndexOf(v,u)', () => { const b = mk(); return b.lastIndexOf('o', u); });
show('includes(v,u)', () => { const b = mk(); return b.includes('o', u); });
show('includes(v,u,u)', () => { const b = mk(); return b.includes('o', u, u); });
show('toString(u)', () => { const b = mk(); return b.toString(u); });
show('toString(u,u,u)', () => { const b = mk(); return b.toString(u, u, u); });
show('toString(hex,u,u)', () => { const b = mk(); return b.toString('hex', u, u); });
show('toString(hex,2,u)', () => { const b = mk(); return b.toString('hex', 2, u); });
show('toString(hex,u,3)', () => { const b = mk(); return b.toString('hex', u, 3); });
show('copy(t,u)', () => { const t = Buffer.alloc(4); const n = mk().copy(t, u); return [n, t.toString('hex')]; });
show('copy(t,u,u)', () => { const t = Buffer.alloc(4); const n = mk().copy(t, u, u); return [n, t.toString('hex')]; });
show('copy(t,1,u,u)', () => { const t = Buffer.alloc(4); const n = mk().copy(t, 1, u, u); return [n, t.toString('hex')]; });
show('readUInt8(u)', () => { const b = mk(); return b.readUInt8(u); });
show('readUInt16LE(u)', () => { const b = mk(); return b.readUInt16LE(u); });
show('equals', () => { const b = mk(); return b.equals(mk()); });
show('compare(t,u...)', () => { const b = mk(); return b.compare(mk(), u, u, u, u); });
show('Buffer.from(s,u)', () => Buffer.from('6162', u).toString('hex'));
show('Buffer.from(s,u,u)', () => Buffer.from('6162', u, u).toString('hex'));
show('Buffer.alloc(n,v,u)', () => Buffer.alloc(3, 'ab', u).toString('hex'));
show('Buffer.byteLength(s,u)', () => Buffer.byteLength('héllo', u));
show('Buffer.concat(l,u)', () => Buffer.concat([mk(), mk()], u).length);
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"
write(str,u) [3,"6162630000000000"]
write(str,u,u) [3,"6162630000000000"]
write(str,u,u,u) [3,"6162630000000000"]
write(str,2,u) [3,"0000616263000000"]
write(str,2,u,u) [3,"0000616263000000"]
write(str,2,2,u) [2,"0000616200000000"]
write(str,u,u,hex) [4,"3631363200000000"]
write(str,enc) [2,"6162000000000000"]
fill(v,u) xxxxxxxxxxx
fill(v,u,u) xxxxxxxxxxx
fill(v,2,u) hexxxxxxxxx
fill(v,u,3) xxxxxxxxxxx
fill(v,u,u,u) xxxxxxxxxxx
slice(u,u) hello world
slice(u,3) hel
slice(2,u) llo world
subarray(u,u) hello world
subarray(u,3) hel
subarray(2,u) llo world
indexOf(v,u) 4
indexOf(v,u,u) 4
indexOf(v,5,u) 7
lastIndexOf(v,u) 7
includes(v,u) true
includes(v,u,u) true
toString(u) hello world
toString(u,u,u) hello world
toString(hex,u,u) 68656c6c6f20776f726c64
toString(hex,2,u) 6c6c6f20776f726c64
toString(hex,u,3) 68656c
copy(t,u) [4,"68656c6c"]
copy(t,u,u) [4,"68656c6c"]
copy(t,1,u,u) [3,"0068656c"]
readUInt8(u) 104
readUInt16LE(u) 25960
equals true
compare(t,u...) 0
Buffer.from(s,u) 36313632
Buffer.from(s,u,u) 36313632
Buffer.alloc(n,v,u) 616261
Buffer.byteLength(s,u) 6
Buffer.concat(l,u) 22
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected.trim_start_matches('\n'));
    let _ = std::fs::remove_dir_all(dir);
}
