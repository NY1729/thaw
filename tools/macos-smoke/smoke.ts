import * as path from "node:path";
import * as os from "node:os";
import * as fs from "node:fs";

function named(): string {
  return new Error("e").stack as string;
}

function main() {
  console.log("hello", [1, 2].map((x) => x * 2));
  console.log(Buffer.from("héllo").toString("hex"));
  console.log(new Float64Array([1.5, 2]).map((x) => x * 2));
  const stack = named();
  console.log(stack.indexOf("at named (") >= 0 && stack.indexOf("at main (") >= 0 ? "stack ok" : "stack bad: " + stack);
  console.log(path.join("a", "b"), os.platform(), os.arch(), fs.existsSync("/tmp"), process.platform);
  console.log(Math.sin(1), new Date(0).toISOString());
}
