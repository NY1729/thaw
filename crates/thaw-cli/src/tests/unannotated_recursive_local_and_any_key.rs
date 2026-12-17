// An unannotated recursive local function passed as a value, and an `any` key indexing an `any` receiver.
// Expected outputs were produced by Node 22 running the same programs.

#[test]
fn unannotated_recursive_local_function_passed_as_a_callback() {
    let source = r#"function check(snd: string[]): void {
  const out: string[] = [];
  function write(x: string, cb: () => void): void { out.push(x); cb(); }
  function drain() {
    if (snd.length === 0) {
      return console.log("done", out.join(","));
    }
    write(snd.shift() as string, drain);
  }
  drain();
}
check(["a", "b", "c"]);
"#;
    assert_eq!(build_and_run_js("rec_local_cb", "main.ts", source, None), "done a,b,c\n");
}

#[test]
fn any_key_indexes_an_any_receiver() {
    let source = r#"import http from "node:http";
const agent: any = new http.Agent({ keepAlive: true });
const name: any = agent.getName({ host: "localhost", port: 1 });
console.log(typeof name, Array.isArray(agent.sockets[name]));
const m: any = { a: [1, 2] };
const k: any = "a";
console.log(m[k].length);
"#;
    assert_eq!(build_and_run_js("any_key_any_recv", "main.ts", source, None), "string false\n2\n");
}
