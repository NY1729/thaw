// A JS function parameter (`cb`) of an AOT class method called from JS is released when the method returns only if the
// method body provably just calls it; every form that may keep it (a nested closure, a global, a field, an array, another
// call, a promise continuation) must keep it usable after the method returned (the JS side calls it later). Each program
// runs with the arena poisoned and swept on every reset, so a premature release shows as garbage or a crash. Expected
// output recorded from Node.
fn function_param_escape_check(name: &str, body: &str, expected: &str) {
    let source = format!(
        "import {{ Transform }} from 'node:stream';\nlet g: any = null;\nconst holder: any = {{}};\nconst fns: any[] = [];\nfunction schedule(f: any, c: any) {{ setTimeout(() => f(null, c), 5); }}\nclass Echo extends Transform {{\n  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {{ {body} }}\n}}\nconst out: string[] = [];\nconst t = new Echo();\nt.on('data', (d: any) => out.push(String(d)));\nt.on('error', (e: any) => out.push('error:' + e.message));\nt.on('close', () => console.log(out.join(',')));\nt.write('aa');\nt.write('bb');\nt.end('cc');\n"
    );
    let dir = std::env::temp_dir().join(format!("thaw-cli-function_param_escape_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output)
        .env("THAW_ARENA_POISON", "1")
        .env("THAW_ARENA_CHECK_SWEEP", "1")
        .env("THAW_ARENA_STRESS", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{name}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn function_param_only_called_is_released_and_works() {
    function_param_escape_check("direct", "cb(null, chunk);", "aa,bb,cc\n");
}

#[test]
fn function_param_called_with_an_error_works() {
    function_param_escape_check("error_call", "cb(new Error('boom'));", "error:boom\n");
}

#[test]
fn function_param_captured_by_a_closure_called_later_survives() {
    function_param_escape_check("closure", "setTimeout(() => cb(null, chunk), 5);", "aa,bb,cc\n");
}

#[test]
fn function_param_stored_in_a_global_called_later_survives() {
    function_param_escape_check("global", "g = cb; setTimeout(() => g(null, chunk), 5);", "aa,bb,cc\n");
}

#[test]
fn function_param_stored_in_a_field_called_later_survives() {
    function_param_escape_check("field", "holder.cb = cb; setTimeout(() => holder.cb(null, chunk), 5);", "aa,bb,cc\n");
}

#[test]
fn function_param_pushed_to_an_array_called_later_survives() {
    function_param_escape_check("array", "fns.push(cb); setTimeout(() => fns.pop()(null, chunk), 5);", "aa,bb,cc\n");
}

#[test]
fn function_param_passed_to_another_call_survives() {
    function_param_escape_check("other_call", "schedule(cb, chunk);", "aa,bb,cc\n");
}

#[test]
fn function_param_called_from_a_promise_continuation_survives() {
    function_param_escape_check("promise", "Promise.resolve().then(() => cb(null, chunk));", "aa,bb,cc\n");
}

// Deferred uses: a closure that reads the `Json` parameter, or a retained `cb`, runs after `_transform` returned. The
// early release must be vetoed, so the values stay alive until the closure runs. The result is printed 100 ms after
// the stream ended and sorted where the stream/microtask drain order is not what is under test.
fn deferred_escape_check(name: &str, body: &str, result: &str, expected: &str) {
    let source = format!(
        "import {{ Transform }} from 'node:stream';\nlet g: any = null;\nconst holder: any = {{}};\nconst fns: any[] = [];\nconst out: string[] = [];\nclass Echo extends Transform {{\n  _transform(chunk: any, enc: string, cb: (e?: Error | null, d?: any) => void): void {{ {body} }}\n}}\nconst t = new Echo();\nt.on('data', (d: any) => out.push(String(d)));\nt.write('aa');\nt.write('bb');\nt.end('cc');\nsetTimeout(() => console.log({result}), 100);\n"
    );
    let dir = std::env::temp_dir().join(format!("thaw-cli-deferred_escape_{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let entry = dir.join("main.ts");
    std::fs::write(&entry, source).unwrap();
    let output = dir.join("app");
    build(&entry, &output, &[], &[], &[], &dir.join("registry"), &[]).unwrap();
    let result = Command::new(&output)
        .env("THAW_ARENA_POISON", "1")
        .env("THAW_ARENA_CHECK_SWEEP", "1")
        .env("THAW_ARENA_STRESS", "1")
        .output()
        .unwrap();
    assert!(result.status.success(), "{name}: {}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{name}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn json_param_read_by_a_stored_closure_after_return_survives() {
    deferred_escape_check("j_closure_pushed", "fns.push(() => String(chunk.length)); cb(null, chunk);", "fns.map((f: any) => f()).join('+')", "2+2+2\n");
}

#[test]
fn json_param_read_by_a_timer_after_return_survives() {
    deferred_escape_check("j_timeout", "setTimeout(() => out.push('t' + chunk.length), 5); cb(null, chunk);", "out.slice().sort().join(',')", "aa,bb,cc,t2,t2,t2\n");
}

#[test]
fn json_param_read_by_a_promise_continuation_after_return_survives() {
    deferred_escape_check("j_promise_then", "Promise.resolve().then(() => out.push('p' + chunk.length)); cb(null, chunk);", "out.slice().sort().join(',')", "aa,bb,cc,p2,p2,p2\n");
}

#[test]
fn json_param_read_by_a_microtask_after_return_survives() {
    deferred_escape_check("j_microtask", "queueMicrotask(() => out.push('m' + chunk.length)); cb(null, chunk);", "out.slice().sort().join(',')", "aa,bb,cc,m2,m2,m2\n");
}

#[test]
fn json_param_read_by_a_closure_in_a_field_after_return_survives() {
    deferred_escape_check("j_field_closure", "holder.last = () => chunk.length; cb(null, chunk);", "String(holder.last())", "2\n");
}

#[test]
fn json_param_read_by_a_closure_in_a_global_after_return_survives() {
    deferred_escape_check("j_global_closure", "g = () => chunk.length; cb(null, chunk);", "String(g())", "2\n");
}

#[test]
fn function_param_called_from_a_microtask_after_return_survives() {
    deferred_escape_check("f_microtask", "queueMicrotask(() => cb(null, chunk));", "out.slice().sort().join(',')", "aa,bb,cc\n");
}

#[test]
fn function_param_promise_continuation_sorted_survives() {
    deferred_escape_check("f_promise_then", "Promise.resolve().then(() => cb(null, chunk));", "out.slice().sort().join(',')", "aa,bb,cc\n");
}

#[test]
fn function_param_retained_in_a_field_called_later_sorted_survives() {
    deferred_escape_check("f_field", "holder.cb = cb; setTimeout(() => holder.cb(null, chunk), 5);", "out.slice().sort().join(',')", "aa,bb,cc\n");
}
