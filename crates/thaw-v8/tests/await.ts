// Awaiting an already-rejected script promise runs the `catch` before a timer that is due, as in Node
// (CI job `thaw-v8`: the output must equal await.expected).
loadScript(`globalThis.held = Promise.reject(new Error("y")); held.catch(() => {});`);
const held: any = getDynamicValue("held");
const raw = getDynamicValue("held");
async function main(): Promise<void> {
  setTimeout(() => console.log("timer"), 1);
  const start = Date.now();
  while (Date.now() - start < 5) {}
  try {
    await held;
  } catch (e) {
    console.log("catch");
  }
  await new Promise<void>((resolve) => setTimeout(resolve, 5));
  setTimeout(() => console.log("timer"), 1);
  const again = Date.now();
  while (Date.now() - again < 5) {}
  try {
    await raw;
  } catch (e) {
    console.log("catch");
  }
}
