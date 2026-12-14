#[test]
fn typed_array_constructor_copies_a_same_type_typed_array() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-typed_copy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    let source = r#"import * as crypto from 'node:crypto';
function main(): void {
  const body = `
    const out = [];
    const kinds = [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array];
    for (const K of kinds) {
      const src = new K([1, 2, 3, 250, 100, 7, 8, 9]);
      const copy = new K(src);
      copy[0] = 99;
      out.push(K.name + ':' + Array.from(src).join(',') + '|' + Array.from(copy).join(',') + '|' + (copy.buffer !== src.buffer));
    }
    const big = new BigInt64Array([1n, -2n, 3n]);
    const bigCopy = new BigInt64Array(big); bigCopy[1] = 9n;
    out.push('big:' + Array.from(big).join(',') + '|' + Array.from(bigCopy).join(','));
    const base = new Uint8Array([10, 20, 30, 40, 50, 60]);
    const sub = base.subarray(2, 5);
    const sc = new Uint8Array(sub);
    sc[0] = 1; base[3] = 77;
    out.push('sub:' + Array.from(sub).join(',') + '|' + Array.from(sc).join(',') + '|' + sc.byteOffset + '|' + sc.length);
    const f32 = new Float32Array([1.5, NaN, -0, Infinity]);
    out.push('f32:' + Array.from(new Float32Array(f32)).map(String).join(',') + '|' + Object.is(new Float32Array(f32)[2], -0));
    const empty = new Uint8Array(new Uint8Array(0));
    out.push('empty:' + empty.length + ':' + empty.buffer.byteLength);
    const b = Buffer.from([1, 2, 3, 4]);
    const bc = Buffer.from(b);
    bc[0] = 9;
    out.push('buf:' + b.join(',') + '|' + bc.join(',') + '|' + Buffer.isBuffer(bc));
    const u = new Uint8Array(b);
    out.push('u8frombuf:' + u.join(',') + '|' + Buffer.isBuffer(u));
    const mix = new Float64Array(new Int8Array([1, -2, 3]));
    out.push('mix:' + Array.from(mix).join(','));
    return out.join('\\n');
  `;
  const f: any = new Function(body);
  console.log(f());
  const data = Buffer.alloc(1 << 20);
  for (let i = 0; i < data.length; i++) data[i] = (i * 13 + 5) & 255;
  const h = crypto.createHash('sha256');
  h.update(data);
  h.update(data.subarray(100, 5000));
  console.log('hash', h.digest('hex'));
  console.log('buffrom', Buffer.from(data).equals(data), Buffer.from(data.subarray(3, 9)).join(','));
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"Int8Array:1,2,3,-6,100,7,8,9|99,2,3,-6,100,7,8,9|true
Uint8Array:1,2,3,250,100,7,8,9|99,2,3,250,100,7,8,9|true
Uint8ClampedArray:1,2,3,250,100,7,8,9|99,2,3,250,100,7,8,9|true
Int16Array:1,2,3,250,100,7,8,9|99,2,3,250,100,7,8,9|true
Uint16Array:1,2,3,250,100,7,8,9|99,2,3,250,100,7,8,9|true
Int32Array:1,2,3,250,100,7,8,9|99,2,3,250,100,7,8,9|true
Uint32Array:1,2,3,250,100,7,8,9|99,2,3,250,100,7,8,9|true
Float32Array:1,2,3,250,100,7,8,9|99,2,3,250,100,7,8,9|true
Float64Array:1,2,3,250,100,7,8,9|99,2,3,250,100,7,8,9|true
big:1,-2,3|1,9,3
sub:30,77,50|1,40,50|0|3
f32:1.5,NaN,0,Infinity|true
empty:0:0
buf:1,2,3,4|9,2,3,4|true
u8frombuf:1,2,3,4|false
mix:1,-2,3
hash c1101c53dbfc61294f28cc193324e36b70423538f4e854d084729e1c4c9c2c18
buffrom true 44,57,70,83,96,109
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
