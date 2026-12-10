/// CPU time of a build: user+system of this process plus its waited-for
/// children, as a delta of /proc/self/stat. Lets a slow wall clock be told
/// apart from a loaded runner. Zero on non-Linux.
struct CpuTimer {
    start_ticks: Option<u64>,
}

impl CpuTimer {
    fn start() -> Self {
        Self {
            start_ticks: cpu_ticks(),
        }
    }

    fn cpu_ms(&self) -> u64 {
        match (self.start_ticks, cpu_ticks()) {
            // USER_HZ is 100 on Linux, so one clock tick is 10 ms.
            (Some(start), Some(end)) => end.saturating_sub(start) * 10,
            _ => 0,
        }
    }
}

#[cfg(target_os = "linux")]
fn cpu_ticks() -> Option<u64> {
    parse_proc_stat_cpu_ticks(&std::fs::read_to_string("/proc/self/stat").ok()?)
}

#[cfg(not(target_os = "linux"))]
fn cpu_ticks() -> Option<u64> {
    None
}

/// utime+stime+cutime+cstime from a /proc/<pid>/stat line, in clock ticks.
/// The comm field is parenthesised and may contain spaces or parentheses, so
/// fields are counted from the last ')'.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_stat_cpu_ticks(stat: &str) -> Option<u64> {
    let after_comm = &stat[stat.rfind(')')? + 1..];
    // after_comm starts at field 3 (state), so utime (field 14) is index 11.
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    fields
        .get(11..=14)?
        .iter()
        .map(|field| field.parse::<u64>().ok())
        .sum()
}

#[test]
fn proc_stat_cpu_ticks_parses_comm_with_spaces_and_parens() {
    let stat = "1 (a b) c) S 0 1 1 0 -1 4194560 100 0 0 0 10 20 30 40 0 0 20 0 1 0";
    assert_eq!(parse_proc_stat_cpu_ticks(stat), Some(100));
    assert_eq!(parse_proc_stat_cpu_ticks("1 (x) S 0"), None);
}

fn record_acceptance_metrics(name: &str, build_time: Duration, build_cpu_ms: u64, output: &Path) {
    let executable_bytes = std::fs::metadata(output).unwrap().len();
    let metrics = serde_json::json!({
        "scenario": name,
        "build_ms": build_time.as_millis(),
        "cpu_ms": build_cpu_ms,
        "executable_bytes": executable_bytes,
    });
    println!("thaw acceptance: {metrics}");
    if let Ok(directory) = std::env::var("THAW_ACCEPTANCE_OUTPUT_DIR") {
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            Path::new(&directory).join(format!("{name}.json")),
            format!("{metrics}\n"),
        )
        .unwrap();
    }
    // A generous ceiling, not a tight target: the heaviest examples (sharp,
    // and hono+react+prisma+postgres, whose bundled Prisma client dominates)
    // legitimately take minutes on a slow, shared CI runner and can drift by
    // a few seconds run to run. Still catches a gross regression (a build
    // that suddenly takes many minutes). On a loaded runner the wall time of the
    // identical build reached 455-482 s (usual 234-346 s, same executable size),
    // so the wall ceiling is 900 s; `cpu_ms` (CPU time of the build, not counting
    // time the runner spent waiting) is recorded alongside to take over as the
    // regression gate once typical values are known.
    assert!(build_time < Duration::from_secs(900), "{metrics}");
    assert!(executable_bytes < 100 * 1024 * 1024, "{metrics}");
}

#[test]
fn builds_and_runs_a_constructor_overload() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-constructor-overload-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        "class Value { value: number; constructor(value: string); constructor(value: number); constructor(value: string | number) { this.value = typeof value === 'number' ? value + 1 : value.length; } } function main(): void { console.log(new Value(41).value); }\n",
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, b"42\n");
    let _ = std::fs::remove_dir_all(dir);
}

/// `this.field.method()` on a class-typed field of `this` (receiver is a
/// member expression, not an identifier) used to fail to build with
/// "unsupported member call target".
#[test]
fn builds_and_runs_a_method_call_through_a_this_field() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-this-field-call-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        "class Foo { x = 1; dbl() { return this.x * 2; } }\nclass Bar { c: Foo = new Foo(); run() { return this.c.dbl(); } }\nconsole.log(new Bar().run());\n",
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, b"2\n");
    let _ = std::fs::remove_dir_all(dir);
}

/// The built-in error classes (`Error`, `TypeError`, ...) as *type*
/// annotations -- parameters, return types, and `const` bindings -- while
/// their runtime representation stays the tagged string `new Error(m)`
/// lowers to. Real trigger: rxjs's `catchError((err: Error) => ...)`, which
/// failed to lower at all with the misleading "unsupported type reference
/// (generics are not supported yet)" because the error family has no
/// `interface` entry of its own.
#[test]
fn builds_and_runs_with_error_typed_annotations() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-error-type-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        "function message(err: Error): string { return err.message; }\n\
         function make(): Error { return new Error(\"boom\"); }\n\
         function main(): void {\n\
         \x20\x20console.log(make().message);\n\
         \x20\x20console.log(message(new Error(\"direct\")));\n\
         \x20\x20const typed: TypeError = new TypeError(\"typed\");\n\
         \x20\x20console.log(typed.name + \":\" + typed.message);\n\
         }\n",
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"boom\ndirect\nTypeError:typed\n");
    let _ = std::fs::remove_dir_all(dir);
}

/// An `any`-typed value is callable, both as a parameter
/// (`function callIt(cb: any) { cb(41); }`) and as a local
/// (`const f: any = (n: number) => ...; f(41);`), while a plain native
/// value in an `any` slot (`function id(x: any)` called as `id(42)`) still
/// works. `any` parameters used to lower to `Dynamic`, an opaque
/// non-coercing placeholder, so a compiled closure passed in stayed a raw
/// native function pointer and the call failed with "call to unknown
/// function `cb`"; the `Json` lowering makes the closure a
/// `registerNativeCallback` handle, which the dynamic-call path recovers.
#[test]
fn builds_and_runs_an_any_typed_callback() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-any-callback-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        "function callIt(cb: any): void { cb(41); }\n\
         function id(value: any): any { return value; }\n\
         function main(): void {\n\
         \x20\x20callIt((n: number) => console.log(n + 1));\n\
         \x20\x20const f: any = (n: number) => console.log(n + 2);\n\
         \x20\x20f(41);\n\
         \x20\x20console.log(id(7));\n\
         }\n",
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"42\n43\n7\n");
    let _ = std::fs::remove_dir_all(dir);
}

/// A fluent class method declared `: this` and returning `this`
/// (`add(x): this { ...; return this; }`), called both through a `const`
/// binding and chained directly off a call or `new` (`c.add(1).add(2)`).
///
/// Two gaps, fixed together: `: this` was rejected outright ("unsupported
/// type annotation TsThisType"), and a method call used as a receiver of
/// another call wasn't recognized (`infer_member_receiver_type` only
/// recovered a `JsValue` receiver, not a native class's declared method
/// return). A `return this` method also can't have the detached/unbound
/// variant thaw otherwise generates, since there `this` is undefined.
#[test]
fn builds_and_runs_a_fluent_this_returning_method() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-fluent-this-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        "class Cart {\n\
         \x20\x20items: number[] = [];\n\
         \x20\x20add(value: number): this {\n\
         \x20\x20\x20\x20this.items.push(value);\n\
         \x20\x20\x20\x20return this;\n\
         \x20\x20}\n\
         \x20\x20count(): number { return this.items.length; }\n\
         }\n\
         function main(): void {\n\
         \x20\x20const cart = new Cart().add(1).add(2).add(3);\n\
         \x20\x20console.log(cart.count());\n\
         \x20\x20const bound = new Cart();\n\
         \x20\x20bound.add(9);\n\
         \x20\x20console.log(bound.count());\n\
         }\n",
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"3\n1\n");
    let _ = std::fs::remove_dir_all(dir);
}

/// `instanceof` against an ordinary, non-Error, same-module class (and a
/// subclass) must work end to end. The module rename pass used to leave an
/// `instanceof` right operand completely unrenamed while the class
/// declaration itself was renamed to `__thawmodN_<Name>`, so thaw-hir's
/// own existence check never found the constructor ("native `instanceof`
/// right operand `User` is not a known class"). The external-import
/// exemption this replaced is covered by
/// `instanceof_recognizes_a_real_npm_exported_error_subclass`; this covers
/// the ordinary local case.
#[test]
fn builds_and_runs_instanceof_against_a_local_class() {
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-instanceof-local-class-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        "class User {}\n\
         class Admin extends User {}\n\
         class Other {}\n\
         function main(): void {\n\
           const user = new User();\n\
           const admin = new Admin();\n\
           console.log(user instanceof User, user instanceof Admin, user instanceof Other);\n\
           console.log(admin instanceof User, admin instanceof Admin, admin instanceof Other);\n\
         }\n",
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "true false false\ntrue true false\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// An `any[]` local declared from another `any[]` local is the same array (a mutation through either shows through the
/// other), as in Node; it used to decode a native copy when the source started as an empty literal.
#[test]
fn builds_and_runs_any_array_aliases_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-any-array-alias-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        r#"function main(): void {
  const r1: any[] = [];
  const b1: any = r1; b1.push(4);
  console.log("anyalias", r1.length);
  const r2: any[] = [];
  r2.push(9);
  const b2: any[] = r2; b2.push(4);
  console.log("pushed-then-alias", r2.length, b2.length);
  const r3: any[] = [];
  const b3: any[] = r3; b3.push(4);
  console.log("emptyalias", r3.length, b3.length);
  const r4: any[] = [0];
  const b4: any[] = r4; b4.push(4);
  console.log("litalias", r4.length, b4.length);
  const r5: any[] = [];
  r5.push(1); r5.push(2);
  const b5 = r5; b5.push(4);
  console.log("inferred", r5.length);
  const r6: any[] = [];
  const b6: any[] = r6;
  r6.push(1);
  console.log("other-direction", b6.length, JSON.stringify(b6));
}
"#,
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "anyalias 1\npushed-then-alias 2 2\nemptyalias 1 1\nlitalias 2 2\ninferred 3\nother-direction 1 [1]\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// `pop` and `shift` on an `any[]` work in place and print what Node prints: the removed element, `undefined` for an
/// empty array or a hole, the new length, aliases, and a few thousand of them in a loop (they were quadratic).
#[test]
fn builds_and_runs_pop_and_shift_on_any_arrays_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-any-array-pop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        r#"function main(): void {
  const rows: any[] = [];
  rows.push(1, "two", { k: 3 }, [4, 5], null, true);
  console.log(rows.pop(), rows.length);
  console.log(rows.pop(), rows.length);
  console.log(JSON.stringify(rows.pop()), rows.length);
  console.log(JSON.stringify(rows.pop()), rows.length);
  console.log(rows.pop(), rows.length);
  console.log(rows.pop(), rows.length);
  const empty: any[] = [];
  const e: any = empty.pop();
  console.log(e === undefined, typeof e, empty.length);
  const holes: any[] = [1, , 3];
  holes.push(undefined);
  console.log(holes.pop() === undefined, holes.length);
  console.log(holes.pop(), holes.length);
  console.log(holes.pop() === undefined, holes.length, 1 in holes);
  const seen: any = rows;
  seen.push(7, 8);
  console.log(seen.pop(), rows.length, rows[0]);
  const stack: any[] = [];
  for (let i = 0; i < 3000; i++) stack.push(i);
  let sum: number = 0;
  while (stack.length > 0) sum += stack.pop();
  console.log(sum, stack.length);
  const q: any[] = [];
  q.push("a", "b", "c");
  console.log(q.shift(), q.length, JSON.stringify(q), q.shift(), q.shift(), q.shift(), q.length);
  const sh: any[] = [, 2, , 4];
  console.log(sh.shift() === undefined, sh.length, 0 in sh, 1 in sh, JSON.stringify(sh));
  const queue: any[] = [];
  for (let i = 0; i < 3000; i++) queue.push(i);
  let first: number = 0;
  while (queue.length > 0) first += queue.shift();
  console.log(first, queue.length);
}
"#,
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "true 5\nnull 4\n[4,5] 3\n{\"k\":3} 2\ntwo 1\n1 0\ntrue undefined 0\ntrue 3\n3 2\ntrue 1 false\n8 1 7\n\
         4498500 0\na 2 [\"b\",\"c\"] b c undefined 0\ntrue 3 true false [2,null,4]\n4498500 0\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Building, stringifying and parsing a few thousand `any` rows, plus a cyclic value, prints what Node prints. The
/// destroy of the many Boxes that alias one big array used to traverse it once per alias (quadratic).
#[test]
fn builds_and_runs_a_json_round_trip_of_any_rows_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-any-json-roundtrip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        r#"function main(): void {
  const rows: any[] = [];
  for (let i = 0; i < 3000; i++) rows.push({ id: i, name: "n" + i, tags: ["a", "b"], v: i / 4 });
  const text: string = JSON.stringify(rows);
  const back: any = JSON.parse(text);
  console.log(text.length, back.length, back[2999].name, back[10].tags.length, back[7].v);
  back.push({ id: -1 });
  console.log(back.length, JSON.stringify(back[3000]), JSON.stringify(rows).length === text.length);
  const cyc: any = { name: "cycle" };
  cyc.self = cyc;
  cyc.list = [cyc, { back: cyc }];
  console.log(cyc.list[1].back.name, cyc.self.self.name);
}
"#,
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "159341 3000 n2999 2 1.75\n3001 {\"id\":-1} true\ncycle cycle\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// `push` on an `any[]` appends to the live array in place (it used to decode the whole array to a native copy and
/// write it back on every call, which made building an array quadratic). The expected text is Node's own output for
/// the same program.
#[test]
fn builds_and_runs_push_on_any_arrays_like_node() {
    let dir = std::env::temp_dir().join(format!("thaw-cli-any-array-push-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("main.ts");
    let output = dir.join("app");
    std::fs::write(
        &source,
        r#"function main(): void {
  const rows: any[] = [];
  const n1: number = rows.push(1);
  const n2: number = rows.push("two", 3);
  console.log(n1, n2, rows.length, JSON.stringify(rows));
  const inner: any[] = [1, 2];
  const holder: any[] = [];
  holder.push(inner);
  inner.push(3);
  console.log(JSON.stringify(holder), holder[0].length);
  const objs: any[] = [];
  const o: any = { a: 1 };
  objs.push(o);
  o.a = 2;
  console.log(JSON.stringify(objs));
  const mixed: any[] = [];
  mixed.push(null, undefined, true, 1.5, "s", [1, [2]], { k: [3] });
  console.log(mixed.length, JSON.stringify(mixed));
  const holes: any[] = [1, , 3];
  const hl: number = holes.push(4);
  console.log(hl, holes.length, 1 in holes, JSON.stringify(holes));
  let calls: number = 0;
  const order: any[] = [];
  const f = (v: number): number => { calls++; order.push(v); return v * 10; };
  const bag: any[] = [];
  const len: number = bag.push(f(1), f(2), bag.length);
  console.log(len, calls, JSON.stringify(bag), JSON.stringify(order));
  const nested: any = { list: [] };
  nested.list.push(5);
  nested.list.push(6);
  console.log(JSON.stringify(nested));
  const big: any[] = [];
  for (let i = 0; i < 2000; i++) big.push(i);
  console.log(big.length, big[0], big[1999]);
  const s: any[] = [];
  const seen: any = s;
  seen.push("x");
  console.log(s.length, s[0]);
}
"#,
    )
    .unwrap();
    build(&source, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output).output().unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(
        String::from_utf8_lossy(&result.stdout),
        "1 3 3 [1,\"two\",3]\n\
         [[1,2,3]] 3\n\
         [{\"a\":2}]\n\
         7 [null,null,true,1.5,\"s\",[1,[2]],{\"k\":[3]}]\n\
         4 4 false [1,null,3,4]\n\
         3 2 [10,20,0] [1,2]\n\
         {\"list\":[5,6]}\n\
         2000 0 1999\n\
         1 x\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn installs_builds_and_serves_the_react_prisma_board_when_enabled() {
    let measure_performance = std::env::var("THAW_RUN_PERFORMANCE").as_deref() == Ok("1");
    if !measure_performance && std::env::var("THAW_RUN_NPM_INTEGRATION").as_deref() != Ok("1") {
        return;
    }
    let project = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/hono-react-prisma-board")
        .canonicalize()
        .unwrap();
    let dir = std::env::temp_dir().join(format!(
        "thaw-cli-react-prisma-board-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let performance_thaw = measure_performance.then(|| {
        let source = std::env::var_os("THAW_PERF_THAW")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/thaw")
            });
        assert!(
            source.is_file(),
            "build target/release/thaw first or set THAW_PERF_THAW"
        );
        let copied = dir.join("thaw-release");
        std::fs::copy(source, &copied).unwrap();
        copied
    });
    let hello_metrics = measure_performance.then(|| {
        let thaw = performance_thaw.as_ref().unwrap();
        let source = dir.join("hello.ts");
        let output = dir.join("hello");
        std::fs::write(
            &source,
            "function main(): void { console.log(\"hello\"); }\n",
        )
        .unwrap();
        let cold_started = Instant::now();
        run_thaw_build(thaw, &source, &output, &dir.join("hello-registry"), None);
        let cold_ms = cold_started.elapsed().as_millis();
        let prepare_started = Instant::now();
        let status = Command::new(thaw).arg("prepare").status().unwrap();
        assert!(status.success(), "thaw prepare failed");
        let prepare_ms = prepare_started.elapsed().as_millis();
        let prepared_started = Instant::now();
        run_thaw_build(thaw, &source, &output, &dir.join("hello-registry"), None);
        let prepared_ms = prepared_started.elapsed().as_millis();
        let cached_started = Instant::now();
        run_thaw_build(thaw, &source, &output, &dir.join("hello-registry"), None);
        (
            cold_ms,
            prepare_ms,
            prepared_ms,
            cached_started.elapsed().as_millis(),
            std::fs::metadata(output).unwrap().len(),
        )
    });
    let database = dir.join("board.db");
    std::fs::File::create(&database).unwrap();
    let database_url = format!("file:{}", database.display());

    run_install(&[project.display().to_string()]).unwrap();
    let status = npm_run_command("db:push", &project, &[])
        .env("DATABASE_URL", &database_url)
        .status()
        .unwrap();
    assert!(status.success());
    let vite_started = Instant::now();
    let assets = build_vite_project(&project).unwrap();
    let vite_ms = vite_started.elapsed().as_millis();
    let package = dir.join("package");
    std::fs::create_dir_all(&package).unwrap();
    let executable = package.join("board");
    let build_started = Instant::now();
    if let Some(thaw) = &performance_thaw {
        run_thaw_build(
            thaw,
            &project.join("server.ts"),
            &executable,
            &dir.join("registry"),
            Some(&assets),
        );
    } else {
        build_with_native_mode(
            &project.join("server.ts"),
            &executable,
            &[],
            &[],
            &[],
            &dir.join("registry"),
            &[],
            false,
            Some(&assets),
            false,
            false,
            false,
        )
        .unwrap();
    }
    let initial_build_ms = build_started.elapsed().as_millis();
    let cached_build_ms = measure_performance.then(|| {
        let started = Instant::now();
        run_thaw_build(
            performance_thaw.as_ref().unwrap(),
            &project.join("server.ts"),
            &executable,
            &dir.join("registry"),
            Some(&assets),
        );
        started.elapsed().as_millis()
    });
    let executable_bytes = std::fs::metadata(&executable).unwrap().len();
    let sidecar_bytes = directory_size(&package.join("board.native"));
    assert!(package
        .join("board.native")
        .join(native_addon_path_component("@prisma/client"))
        .join("native.node")
        .is_file());
    let moved = dir.join("moved");
    std::fs::rename(package, &moved).unwrap();
    let executable = moved.join("board");

    let probe = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let mut child = Command::new(executable)
        .env("DATABASE_URL", database_url)
        .env("PORT", port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let request = |method: &str, path: &str, body: &str| {
        let mut stream = (0..200)
            .find_map(|_| match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => Some(stream),
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(10));
                    None
                }
            })
            .expect("compiled bulletin board did not start");
        stream
            .write_all(
                format!(
                    "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    };
    assert!(request("GET", "/api/posts", "").contains(r#"{"posts":[]}"#));
    let created = request(
        "POST",
        "/api/posts",
        r#"{"author":"Yuu","message":"compiled"}"#,
    );
    assert!(created.contains(r#""author":"Yuu""#));
    assert!(created.contains(r#""message":"compiled""#));
    let listed = request("GET", "/api/posts", "");
    assert!(listed.contains(r#""author":"Yuu""#));
    assert!(listed.contains(r#""message":"compiled""#));
    assert!(request("GET", "/", "").contains("<title>Thaw掲示板</title>"));
    child.kill().unwrap();
    child.wait().unwrap();
    if measure_performance {
        let (hello_cold_ms, prepare_ms, hello_prepared_ms, hello_cached_ms, hello_bytes) =
            hello_metrics.unwrap();
        let cached_build_ms = cached_build_ms.unwrap();
        let metrics = serde_json::json!({
            "hello": {
                "cold_build_ms": hello_cold_ms,
                "prepare_ms": prepare_ms,
                "prepared_build_ms": hello_prepared_ms,
                "cached_build_ms": hello_cached_ms,
                "executable_bytes": hello_bytes,
            },
            "board": {
                "vite_ms": vite_ms,
                "prepared_build_ms": initial_build_ms,
                "cached_build_ms": cached_build_ms,
                "executable_bytes": executable_bytes,
                "sidecar_bytes": sidecar_bytes,
            },
        });
        println!("thaw performance: {metrics}");
        if let Ok(path) = std::env::var("THAW_PERF_OUTPUT") {
            let path = Path::new(&path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, format!("{metrics}\n")).unwrap();
        }
        assert!(
            hello_cached_ms < 30_000,
            "cached Hello build took {hello_cached_ms} ms"
        );
        assert!(
            hello_bytes < 20 * 1024 * 1024,
            "Hello executable grew to {hello_bytes} bytes"
        );
        assert!(
            cached_build_ms < 60_000,
            "cached board build took {cached_build_ms} ms"
        );
        assert!(
            executable_bytes < 50 * 1024 * 1024,
            "board executable grew to {executable_bytes} bytes"
        );
        assert!(
            sidecar_bytes < 50 * 1024 * 1024,
            "board native sidecar grew to {sidecar_bytes} bytes"
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

fn directory_size(path: &Path) -> u64 {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                directory_size(&path)
            } else {
                entry.metadata().map(|metadata| metadata.len()).unwrap_or(0)
            }
        })
        .sum()
}

fn run_thaw_build(
    thaw: &Path,
    input: &Path,
    output: &Path,
    registry: &Path,
    assets: Option<&Path>,
) {
    let mut command = Command::new(thaw);
    command
        .arg("build")
        .arg(input)
        .arg("--registry")
        .arg(registry)
        .arg("--external-native")
        .arg("-o")
        .arg(output);
    if let Some(assets) = assets {
        command.arg("--assets").arg(assets);
    }
    let result = command.output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
