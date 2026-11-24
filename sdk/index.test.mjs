import test from 'node:test';
import assert from 'node:assert/strict';
import { Styk, StykError } from './index.mjs';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

function fake(handler) {
  const calls = [];
  const client = new Styk({ token: 'test-token', fetch: async (url, request) => {
    const rpc = JSON.parse(request.body);
    calls.push(rpc.params);
    const value = await handler(rpc.params.name, rpc.params.arguments);
    return new Response(JSON.stringify({ jsonrpc: '2.0', id: rpc.id, result: { structuredContent: value } }), { headers: { 'content-type': 'application/json' } });
  } });
  return { client, calls };
}

test('long waits resume from each returned cursor', async () => {
  let count = 0;
  const { client, calls } = fake(() => ++count === 1
    ? { events: [], next: '10', timed_out: true }
    : { events: [{ kind: 'task' }], next: '11', timed_out: false });
  const page = await client.waitFor('msg_task', { since: '9', timeoutMs: 1000 });
  assert.equal(page.next, '11');
  assert.equal(calls[0].arguments.since, '9');
  assert.equal(calls[1].arguments.since, '10');
});

test('subscription acknowledgement is explicit and compare-and-swap', async () => {
  const { client, calls } = fake(() => ({ cursor: '4', next: '8', events: [], generation: 'consumer1' }));
  const sub = client.subscription('reviews');
  const page = await sub.read();
  assert.equal(calls.length, 1);
  await sub.ack(page);
  assert.deepEqual(calls[1], { name: 'ack_subscription', arguments: { name: 'reviews', cursor: '8', if_cursor: '4', generation: 'consumer1' } });
});

test('workers complete using their capability and pinned artifacts', async () => {
  const { client, calls } = fake((name, args) => name === 'claim_task' ? { claim_token: 'capability' } : args);
  const artifacts = [{ kind: 'file', path: 'report.md', version: 3 }];
  await client.runTask('msg_task', async () => ({ result: 'Done', artifacts }));
  assert.deepEqual(calls.map(c => c.name), ['claim_task', 'complete_task']);
  assert.deepEqual(calls[1].arguments, { task_id: 'msg_task', claim_token: 'capability', result: 'Done', artifacts });
});

test('claim loss aborts the worker and never completes or fails a replacement claim', async () => {
  const { client, calls } = fake(name => {
    if (name === 'claim_task') return { claim_token: 'old' };
    if (name === 'renew_task') throw new StykError('claim_lost');
    throw new Error('must not settle');
  });
  let stopped = false;
  await assert.rejects(client.runTask('msg_task', ({ signal }) => new Promise(resolve => {
    signal.addEventListener('abort', () => { stopped = true; resolve({ result: 'late', artifacts: [] }); });
  }), { leaseSeconds: 1 }), /claim_lost/);
  assert.equal(stopped, true);
  assert.deepEqual(calls.map(c => c.name), ['claim_task', 'renew_task']);
});

test('failed workers record a failure and preserve the original error', async () => {
  const { client, calls } = fake(name => name === 'claim_task' ? { claim_token: 'held' } : {});
  await assert.rejects(client.runTask('msg_task', async () => { throw new Error('test failed'); }), /test failed/);
  assert.equal(calls[1].name, 'fail_task');
  assert.equal(calls[1].arguments.reason, 'test failed');
});

test('HTTP failures do not retry ambiguous mutations', async () => {
  let calls = 0;
  const client = new Styk({ token: 'secret', fetch: async () => { calls++; return new Response('', { status: 503 }); } });
  await assert.rejects(client.call('post_message', {}), /503/);
  assert.equal(calls, 1);
  assert.throws(() => new Styk({ url: 'http://example.com/mcp', token: 'secret' }), /HTTPS/);
});

test('SSE responses select the matching request, not notifications', async () => {
  const client = new Styk({ token: 'test', fetch: async () => new Response(
    'data: {"jsonrpc":"2.0","method":"notifications/ready"}\n\ndata: {"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"ok":true}}}\n\n',
    { headers: { 'content-type': 'text/event-stream' } }) });
  assert.deepEqual(await client.call('whoami'), { ok: true });
});

test('file and attachment tools preserve native MCP content without structured data', async () => {
  const content = [{ type: 'text', text: 'File contents and their untrusted-content notice' }];
  const client = new Styk({ token: 'test', fetch: async () => new Response(JSON.stringify({
    jsonrpc: '2.0', id: 1, result: { content },
  }), { headers: { 'content-type': 'application/json' } }) });
  assert.deepEqual(await client.call('read_file', { room: 'work', file_id: 'file_1', version: 1 }), { content });
});

test('CLI run settles the actual subprocess using its result file and failure status', { timeout: 10_000 }, async () => {
  const calls = [];
  const server = createServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const rpc = JSON.parse(Buffer.concat(chunks));
    assert.equal(request.headers.authorization, 'Bearer cli-test-token');
    calls.push(rpc.params);
    const result = rpc.params.name === 'claim_task'
      ? { id: 'msg_task', claim_token: 'cli-claim', state: 'claimed' }
      : { id: 'msg_task', state: rpc.params.name === 'complete_task' ? 'completed' : 'failed' };
    response.setHeader('content-type', 'application/json');
    response.end(JSON.stringify({ jsonrpc: '2.0', id: rpc.id, result: { structuredContent: result } }));
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const directory = await mkdtemp(join(tmpdir(), 'styk-cli-'));
  const resultPath = join(directory, 'result.json');
  const cli = fileURLToPath(new URL('./cli.mjs', import.meta.url));
  const execute = async command => {
    const child = spawn(process.execPath, [cli, 'run', 'msg_task', '--result-file', resultPath, '--', process.execPath, '--input-type=commonjs', '-e', command, resultPath], {
      env: { ...process.env, STYK_TOKEN: 'cli-test-token', STYK_URL: `http://127.0.0.1:${server.address().port}/mcp` },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '', stderr = '';
    child.stdout.on('data', data => { stdout += data; });
    child.stderr.on('data', data => { stderr += data; });
    const [code] = await once(child, 'close');
    return { code, stdout, stderr };
  };
  try {
    const payload = { result: 'Subprocess produced a report', artifacts: [{ kind: 'external', url: 'https://example.com/report', revision: '1' }] };
    const success = await execute(`require('node:fs').writeFileSync(process.argv[1], ${JSON.stringify(JSON.stringify(payload))})`);
    assert.equal(success.code, 0, success.stderr);
    assert.equal(JSON.parse(success.stdout).state, 'completed');
    assert.deepEqual(calls[1].arguments.artifacts, payload.artifacts);
    assert.equal(calls[1].arguments.claim_token, 'cli-claim');
    const failure = await execute('process.exit(2)');
    assert.equal(failure.code, 1);
    assert.deepEqual(calls.map(c => c.name), ['claim_task', 'complete_task', 'claim_task', 'fail_task']);
    assert(!failure.stderr.includes('cli-test-token'));
  } finally {
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
    await rm(directory, { recursive: true, force: true });
  }
});
