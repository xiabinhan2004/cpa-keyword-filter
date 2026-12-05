const http = require('node:http');
const fs = require('node:fs');

const port = Number(process.argv[2]);
const readyPath = process.argv[3];
const recordPath = process.argv[4];
if (!Number.isInteger(port) || !readyPath || !recordPath) {
  process.stderr.write('usage: node mock-upstream.js <port> <ready-file> <record-file>\n');
  process.exit(2);
}

function safeHeaders(headers) {
  const out = {};
  for (const [name, value] of Object.entries(headers)) {
    out[name] = /authorization|cookie|token|secret|key|auth/i.test(name) ? '<redacted>' : value;
  }
  return out;
}

function appendRecord(record) {
  fs.appendFileSync(recordPath, JSON.stringify(record) + '\n', 'utf8');
}

function sendJson(res, status, value) {
  const body = JSON.stringify(value);
  res.statusCode = status;
  res.setHeader('content-type', 'application/json');
  res.setHeader('content-length', Buffer.byteLength(body));
  res.end(body);
}

function sendSse(res, model) {
  const id = 'mock-stream';
  const chunks = [
    `data: ${JSON.stringify({ id, object: 'chat.completion.chunk', model, choices: [{ index: 0, delta: { role: 'assistant', content: 'mock-ok' }, finish_reason: null }] })}\n\n`,
    `data: ${JSON.stringify({ id, object: 'chat.completion.chunk', model, choices: [{ index: 0, delta: { content: ' done' }, finish_reason: 'stop' }], usage: { prompt_tokens: 2, completion_tokens: 2, total_tokens: 4 } })}\n\n`,
    'data: [DONE]\n\n'
  ];
  res.statusCode = 200;
  res.setHeader('content-type', 'text/event-stream');
  res.setHeader('cache-control', 'no-cache');
  res.setHeader('connection', 'close');
  for (const chunk of chunks) res.write(chunk);
  res.end();
}

const server = http.createServer((req, res) => {
  const chunks = [];
  req.on('data', chunk => chunks.push(chunk));
  req.on('end', () => {
    const body = Buffer.concat(chunks).toString('utf8');
    appendRecord({ method: req.method, url: req.url, headers: safeHeaders(req.headers), body });

    if (req.method === 'GET' && req.url === '/console/enterprises/personal/models') {
      sendJson(res, 200, {
        code: 0,
        msg: 'ok',
        data: {
          agents: [{ name: 'cli', models: ['wb-probe', 'wb-other'] }],
          models: [
            { id: 'wb-probe', name: 'wb-probe', contextWindow: 131072, maxTokens: 4096 },
            { id: 'wb-other', name: 'wb-other', contextWindow: 131072, maxTokens: 4096 }
          ]
        }
      });
      return;
    }

    if (req.method === 'POST' && req.url === '/v2/chat/completions') {
      let model = 'unknown';
      try { model = JSON.parse(body).model || model; } catch (_) {}
      sendSse(res, model);
      return;
    }

    sendJson(res, 404, { code: 404, msg: 'mock endpoint not found' });
  });
});

server.on('error', err => {
  process.stderr.write(String(err.stack || err) + '\n');
  process.exit(1);
});
server.listen(port, '127.0.0.1', () => {
  fs.writeFileSync(readyPath, String(server.address().port), 'utf8');
  process.stdout.write(`mock-upstream listening on 127.0.0.1:${server.address().port}\n`);
});

function stop() { server.close(() => process.exit(0)); }
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
