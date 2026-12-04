const { Hono } = require('hono');
const app = new Hono();
app.use('*', async (c, next) => { c.header('x-a', '1'); await next(); });
app.use('/api/*', async (c, next) => { const t = c.req.header('x-t'); await next(); c.header('x-b', String(t)); });
app.get('/', (c) => c.text('hi'));
app.get('/users/:id', (c) => c.json({ id: c.req.param('id'), q: c.req.query('q') || null }));
app.post('/api/echo', async (c) => c.json(await c.req.json()));
exports.N = 600;
exports.run = async (i) => {
  let n = 0;
  const r1 = await app.request('/');
  n += (await r1.text()).length;
  const r2 = await app.request('/users/' + i + '?q=x');
  n += (await r2.text()).length;
  const r3 = await app.request('/api/echo', { method: 'POST', body: JSON.stringify({ a: i }), headers: { 'content-type': 'application/json', 'x-t': 'z' } });
  n += (await r3.text()).length;
  return n;
};
