import { Hono } from "hono";
const app = new Hono();
app.use("*", async (c, next) => { c.header("x-a", "1"); await next(); });
app.get("/", (c) => c.text("hi"));
app.get("/users/:id", (c) => c.json({ id: c.req.param("id"), q: c.req.query("q") || "" }));
app.post("/sum", async (c) => {
  const body = (await c.req.json()) as { a: number; b: number };
  return c.json({ total: body.a + body.b });
});
async function main(): Promise<void> {
  const N = 600;
  let acc = 0;
  const t0 = Date.now();
  for (let i = 0; i < N; i++) {
    const r1 = await app.request("/");
    acc = (acc * 31 + (await r1.text()).length) | 0;
    const r2 = await app.request("/users/" + i + "?q=x");
    acc = (acc * 31 + (await r2.text()).length) | 0;
    const r3 = await app.request("/sum", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ a: i, b: 2 }) });
    acc = (acc * 31 + (await r3.text()).length) | 0;
  }
  const ms = Date.now() - t0;
  console.log(JSON.stringify({ n: N, ms, rps: Math.round(N * 3000 / ms), chk: acc }));
}
