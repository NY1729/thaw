// node:child_process on V8. child.expected is what `node` prints for the same program.
import { spawn, exec, execFile, spawnSync, execSync, execFileSync } from "node:child_process";

const a = spawnSync("sh", ["-c", "printf out; printf err >&2; exit 3"], { encoding: "utf8" });
console.log("spawnSync", a.status, String(a.stdout), String(a.stderr), a.signal === null);
console.log("input", String(spawnSync("cat", [], { input: "hello", encoding: "utf8" }).stdout));
console.log("execSync", String(execSync("echo sync", { encoding: "utf8" })).trim());
console.log("execFileSync", String(execFileSync("printf", ["%s-%s", "a", "b"], { encoding: "utf8" })));
const t = spawnSync("sleep", ["5"], { timeout: 100 });
console.log("timeout", String(t.signal), t.status === null);
const n = spawnSync("/no/such/bin", []);
console.log("enoent", String((n.error as any).code));
try {
  execSync("exit 7", { stdio: "pipe" });
} catch (e: any) {
  console.log("execSync status", Number(e.status));
}

exec("echo from-exec; echo oops >&2", (error, stdout, stderr) => {
  console.log("exec", error === null, String(stdout).trim(), String(stderr).trim());
  execFile("sh", ["-c", "exit 4"], (error2: any) => {
    console.log("execFile code", Number(error2.code));
    step2();
  });
});

function step2() {
  const child = spawn("cat", []);
  let got = "";
  child.stdout.on("data", (d: any) => { got += String(d); });
  child.on("exit", (code: any) => console.log("cat exit", Number(code)));
  child.on("close", (code: any) => {
    console.log("cat close", Number(code), got);
    step3();
  });
  child.stdin.write("piped ");
  child.stdin.end("data");
}

function step3() {
  const child = spawn("sleep", ["10"]);
  child.on("spawn", () => {
    console.log("spawned", Number(child.pid) > 0);
    console.log("kill", child.kill("SIGTERM"), child.killed);
  });
  child.on("close", (code: any, signal: any) => {
    console.log("killed close", code === null, String(signal));
    step4();
  });
}

function step4() {
  const bad = spawn("/no/such/bin", []);
  bad.on("error", (e: any) => console.log("spawn error", String(e.code), String(e.message)));
  bad.on("close", () => {
    console.log("bad closed");
    const inherit = spawn("echo", ["inherited"], { stdio: "inherit" });
    inherit.on("close", (code: any) => {
      console.log("inherit close", Number(code));
      process.exitCode = 0;
    });
  });
}
