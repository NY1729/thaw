// An awaited rejection inside an `if` inside a `try` goes to the catch at once: the rest of the `if` branch must not
// run on the resumed frame (it used to run with an undefined value, and the server below crashed).
// Expected outputs were produced by Node 22 running the same programs.

#[test]
fn awaited_rejection_in_an_if_branch_inside_try_reaches_the_catch() {
    let source = r#"async function bad() { await null; throw new Error("x"); }
async function withReturn(c) {
  try {
    if (c) { const b = await bad(); return console.log("ok", b); }
    console.log("no");
  } catch (e) { console.log("caught", e.message); }
}
async function withoutReturn(c) {
  try {
    if (c) { const b = await bad(); console.log("ok", b); }
  } catch (e) { console.log("caught", e.message); }
}
async function elseBranch(c) {
  try {
    if (!c) { console.log("no"); } else { const b = await bad(); console.log("ok", b); }
  } catch (e) { console.log("caught else", e.message); }
}
await withReturn(true);
await withoutReturn(true);
await elseBranch(true);
"#;
    assert_eq!(
        build_and_run_js("async_try_if_reject", "main.mjs", source, None),
        "caught x\ncaught x\ncaught else x\n"
    );
}

#[test]
fn json_parse_error_after_await_in_an_if_branch_is_caught() {
    let source = r#"async function readJson(s) {
  await new Promise((r) => setTimeout(r, 5));
  return s ? JSON.parse(s) : undefined;
}
async function run(method, s) {
  const send = (status, body) => { console.log(status, JSON.stringify(body)); };
  try {
    if (method === 'POST') {
      const body = await readJson(s);
      const item = { name: String(body.name), tags: body.tags ?? [] };
      return send(201, item);
    }
    send(405, { error: 'method' });
  } catch (e) {
    send(400, { error: e.message.slice(0, 20) });
  }
}
await run('POST', '{oops');
await run('POST', '{"name":"a"}');
await run('GET', '');
"#;
    assert_eq!(
        build_and_run_js("async_try_if_json", "main.mjs", source, None),
        "400 {\"error\":\"Expected property na\"}\n201 {\"name\":\"a\",\"tags\":[]}\n405 {\"error\":\"method\"}\n"
    );
}
