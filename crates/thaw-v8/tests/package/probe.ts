import { run, later } from "probe";

async function main(): Promise<void> {
  console.log(await run(async (value) => (await later(value)) * 2));
}
