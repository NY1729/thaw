// PGO training for what a server does per request: the web API objects, a middleware chain of async
// functions, path matching and JSON. node:http is a registry module, which this runner does not have.
class Router {
  #routes = [];
  use(method, pattern, handler) {
    this.#routes.push({ method, pattern: new RegExp('^' + pattern.replace(/:(\w+)/g, '(?<$1>[^/]+)') + '$'), handler });
    return this;
  }
  async fetch(request) {
    const url = new URL(request.url);
    for (const { method, pattern, handler } of this.#routes) {
      const match = request.method === method && pattern.exec(url.pathname);
      if (!match) continue;
      const context = { request, params: { ...match.groups }, query: Object.fromEntries(url.searchParams), headers: new Headers() };
      const chain = [async (c, next) => { c.headers.set('x-a', '1'); return next(); }, handler];
      const run = async (i) => chain[i](context, () => run(i + 1));
      return run(0);
    }
    return new Response('not found', { status: 404 });
  }
}
const app = new Router()
  .use('GET', '/', async (c) => new Response('hi', { headers: c.headers }))
  .use('GET', '/users/:id', async (c) => Response.json({ id: c.params.id, q: c.query.q || '' }))
  .use('POST', '/sum', async (c) => { const body = await c.request.json(); return new Response(JSON.stringify({ total: body.a + body.b }), { headers: { 'content-type': 'application/json' } }); });
(async () => {
  let bytes = 0;
  for (let i = 0; i < 3000; i++) {
    for (const request of [new Request('http://localhost/users/' + i + '?q=z'), new Request('http://localhost/'), new Request('http://localhost/sum', { method: 'POST', body: JSON.stringify({ a: i, b: 1 }) })]) {
      const response = await app.fetch(request);
      response.headers.forEach((value, name) => { bytes += name.length + value.length; });
      bytes += (await response.text()).length;
    }
  }
  console.log(bytes > 0 ? 'ok' : 'empty');
})();
