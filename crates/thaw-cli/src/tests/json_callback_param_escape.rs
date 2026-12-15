// A `Json` callback parameter the closure body only reads is destroyed when the callback returns; every form that may
// keep it (global, field, closure capture, array, other call, spread, await, ...) must keep the value alive. Each
// program runs with the arena poisoned and swept on every reset, so a premature destroy shows as garbage or a crash.
fn json_param_escape_check(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("thaw-cli-json_param_escape_{name}-{}", std::process::id()));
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

fn json_param_escape_program(body: &str, result: &str) -> String {
    format!(
        "import {{ Transform }} from 'node:stream';\nlet g: any = null;\nconst arr: any[] = [];\nconst holder: any = {{}};\nconst fns: any[] = [];\nfunction sink(x: any) {{ arr.push(x); }}\nconst t = new Transform({{ transform(chunk: any, enc: any, cb: any) {{ {body} }} }});\nt.on('data', () => {{}});\nt.on('end', () => {{ console.log({result}); }});\nt.write('aa');\nt.write('bb');\nt.end('cc');\n"
    )
}

#[test]
fn json_callback_param_assigned_to_a_global_survives() {
    json_param_escape_check("global", &json_param_escape_program("g = chunk; cb(null, chunk);", "String(g)"), "cc\n");
}

#[test]
fn json_callback_param_assigned_to_a_local_survives() {
    json_param_escape_check(
        "local",
        &json_param_escape_program("const l: any = chunk; cb(null, l); arr.push(String(l));", "arr.join(\",\")"),
        "aa,bb,cc\n",
    );
}

#[test]
fn json_callback_param_stored_into_a_field_survives() {
    json_param_escape_check("field", &json_param_escape_program("holder.last = chunk; cb(null, chunk);", "String(holder.last)"), "cc\n");
}

#[test]
fn json_callback_param_captured_by_a_closure_survives() {
    json_param_escape_check(
        "closure",
        &json_param_escape_program("fns.push(() => String(chunk)); cb(null, chunk);", "fns.map((f: any) => f()).join(\",\")"),
        "aa,bb,cc\n",
    );
}

#[test]
fn json_callback_param_stored_into_an_array_survives() {
    json_param_escape_check(
        "array",
        &json_param_escape_program("arr.push(chunk); cb(null, chunk);", "arr.map(String).join(\",\")"),
        "aa,bb,cc\n",
    );
    json_param_escape_check(
        "array_literal",
        &json_param_escape_program("holder.list = [chunk, chunk]; cb(null, chunk);", "holder.list.map(String).join(\",\")"),
        "cc,cc\n",
    );
}

#[test]
fn json_callback_param_passed_to_another_call_survives() {
    json_param_escape_check("other_call", &json_param_escape_program("sink(chunk); cb(null, chunk);", "arr.map(String).join(\",\")"), "aa,bb,cc\n");
}

#[test]
fn json_callback_param_spread_into_a_call_survives() {
    json_param_escape_check("spread", &json_param_escape_program("arr.push(...[chunk]); cb(null, chunk);", "arr.map(String).join(\",\")"), "aa,bb,cc\n");
}

#[test]
fn json_callback_param_awaited_survives() {
    json_param_escape_check(
        "awaited",
        "import { Transform } from 'node:stream';\nlet g: any = null;\nconst t = new Transform({ async transform(chunk: any, enc: any, cb: any) { const v = await chunk; g = v; cb(null, v); } });\nt.on('data', () => {});\nt.on('end', () => { console.log(String(g)); });\nt.write('aa');\nt.write('bb');\nt.end('cc');\n",
        "cc\n",
    );
}

// The read-only forms (callee, nullish check, forwarded in the argument array) are the destroyed ones.
#[test]
fn json_callback_param_only_forwarded_to_the_callback_still_works() {
    json_param_escape_check(
        "forwarded",
        "import { Transform } from 'node:stream';\nconst out: string[] = [];\nconst t = new Transform({ transform(chunk: any, enc: any, cb: any) { cb(null, chunk); } });\nt.on('data', (d: any) => out.push(String(d)));\nt.on('end', () => { console.log(out.join(',')); });\nt.write('aa');\nt.write('bb');\nt.end('cc');\n",
        "aa,bb,cc\n",
    );
}
