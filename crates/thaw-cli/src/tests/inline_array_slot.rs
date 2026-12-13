#[test]
fn indexed_array_access_keeps_every_edge_case_of_the_runtime_path() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-inline_array_slot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    // Holes, negative zero, index == length, huge/fractional/NaN/string indexes, growth past the end, a shrinking
    // array in a loop, a frozen array and a tuple: the inline in-bounds fast path must leave all of them to the
    // runtime calls exactly as before.
    let source = r#""use strict";
function show(label: string, value: unknown): void { console.log(label, String(value)); }
function main(): void {
  const nums: number[] = [10, 20, 30];
  // reads: in range, at length, past length, negative, fractional, NaN, negative zero, huge
  show("r0", nums[0]);
  show("r2", nums[2]);
  show("rlen", nums[3]);
  show("rneg", nums[-1]);
  show("rfrac", nums[1.5]);
  show("rnan", nums[NaN]);
  show("rnegzero", nums[-0]);
  show("rhuge", nums[4294967295]);
  show("rhuger", nums[1e300]);
  show("rinf", nums[Infinity]);
  // writes: in range, at length (grows), past length (hole), negative, fractional
  nums[1] = 21;
  nums[3] = 40;
  nums[6] = 70;
  show("wlen", nums.length);
  show("whole", nums[5]);
  show("w6", nums[6]);
  show("join", nums.join(","));
  (nums as any)[-1] = 99;
  (nums as any)[1.5] = 98;
  show("wlen2", nums.length);
  nums[-0] = 11;
  show("wnegzero", nums[0]);
  // holes through delete and reads
  const holes: number[] = [1, 2, 3, 4];
  delete (holes as any)[1];
  show("hole", holes[1]);
  show("holeIn", 1 in holes);
  holes[1] = 22;
  show("holeFilled", holes[1]);
  show("holeIn2", 1 in holes);
  // string index
  const anyArr: any = nums;
  show("s1", anyArr["1"]);
  show("sfoo", anyArr["foo"]);
  // shrink during loop
  const shrink: number[] = [1, 2, 3, 4, 5, 6];
  let seen = 0;
  for (let i = 0; i < shrink.length; i++) {
    seen += shrink[i];
    if (i === 1) shrink.length = 3;
  }
  show("shrinkSeen", seen);
  show("shrinkAfter", shrink.length);
  show("shrinkRead", shrink[4]);
  shrink[5] = 6;
  show("shrinkRegrow", shrink.length);
  // growth by push then indexed writes in a loop
  const grow: boolean[] = [];
  for (let i = 0; i < 10; i++) grow.push(i % 2 === 0);
  for (let i = 0; i < 10; i += 3) grow[i] = false;
  show("grow", grow.join(","));
  grow[12] = true;
  show("growHole", grow[11]);
  show("growLen", grow.length);
  // strings and tuples
  const words: string[] = ["a", "b"];
  words[2] = "c";
  words[5] = "f";
  show("words", words.join("|"));
  show("wordsHole", words[4]);
  const pair: [number, string] = [1, "x"];
  pair[0] = 2;
  show("pair", pair.join(","));
  // frozen: writes ignored, reads fine
  const frozen: number[] = Object.freeze([1, 2, 3]) as number[];
  try { frozen[0] = 9; } catch (e: any) { show("frozenThrow", e.message); }
  show("frozen", frozen[0]);
  // empty array
  const empty: number[] = [];
  show("empty", empty[0]);
  empty[0] = 5;
  show("emptyAfter", empty[0] + "/" + empty.length);
  // large sparse write
  const sparse: number[] = [];
  sparse[1000] = 1;
  show("sparse", sparse.length + ":" + sparse[999] + ":" + sparse[1000]);
  // computed index arithmetic
  let total = 0;
  const data: number[] = [];
  for (let i = 0; i < 100; i++) data[i] = i * 2;
  for (let i = 0; i < 100; i++) total += data[(i * 7) % 100] + data[i / 2];
  show("total", total);
}
"#;
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    // Expected output produced by Node 22 running the same program.
    let expected = r#"r0 10
r2 30
rlen undefined
rneg undefined
rfrac undefined
rnan undefined
rnegzero 10
rhuge undefined
rhuger undefined
rinf undefined
wlen 7
whole undefined
w6 70
join 10,21,30,40,,,70
wlen2 7
wnegzero 11
hole undefined
holeIn false
holeFilled 22
holeIn2 true
s1 21
sfoo undefined
shrinkSeen 6
shrinkAfter 3
shrinkRead undefined
shrinkRegrow 6
grow false,false,true,false,true,false,false,false,true,false
growHole undefined
growLen 13
words a|b|c|||f
wordsHole undefined
pair 2,x
frozenThrow Cannot assign to read only property '0' of object '[object Array]'
frozen 1
empty undefined
emptyAfter 5/1
sparse 1001:undefined:1
total NaN
"#;
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    let _ = std::fs::remove_dir_all(dir);
}
