const express = require('express');
const http = require('http');
const net = require('net');
const app = express();
app.use((req, res, next) => { res.setHeader('x-a', '1'); next(); });
app.get('/u/:id', (req, res) => res.json({ id: req.params.id }));
exports.N = 300;
exports.run = (i) => new Promise((resolve) => {
  const req = new http.IncomingMessage(new net.Socket());
  req.url = '/u/' + i; req.method = 'GET'; req.headers = {};
  const res = new http.ServerResponse(req);
  res.write = () => true; res.writeHead = () => res;
  res.end = (c) => { resolve(String(c).length); return res; };
  app.handle(req, res, () => resolve(0));
});
