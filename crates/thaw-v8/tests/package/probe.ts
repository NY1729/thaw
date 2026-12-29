import { run, later } from "probe";

async function main(): Promise<void> {
  // uses an import: compiled, and waits synchronously inside the package's microtask
  console.log(await run(async (value) => (await later(value)) * 2));
  // self-contained: runs as JavaScript
  console.log(await run(async (value) => value + 1));
}
