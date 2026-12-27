import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const host = '127.0.0.1';
const server = fileURLToPath(new URL('../server.mjs', import.meta.url));
const idea = '紧急任务是否可以打破免打扰？';
const answer = '仅本人主动订阅时允许';
const followUp = '如何验证夜班交接？';
const decision = {
  title: '夜班提醒', summary: '需明确提醒边界', body: '强制提醒可能增加打扰。',
  question: '哪些成员可以收到例外提醒？', options: [answer, '所有当班成员']
};
const resolved = {
  title: '夜班交接验证', summary: '先模拟成员退出订阅', body: '确认退出后不会收到额外提醒。',
  question: '', options: []
};

// The test process, app server and fake CLI keep separate process environments.
// Only the isolated fixture directory is on the child PATH.
async function start(t) {
  const dir = await mkdtemp(join(tmpdir(), 'mixwork-http-'));
  let child, closed;
  t.after(async () => {
    if (child && child.exitCode === null && child.signalCode === null) {
      child.kill('SIGTERM');
      const kill = setTimeout(() => child.kill('SIGKILL'), 2000);
      try { await closed; } finally { clearTimeout(kill); }
    }
    await rm(dir, { recursive: true, force: true });
  });

  const fake = join(dir, 'model.mjs');
  const config = join(dir, 'providers.json');
  await writeFile(fake, `
    import { readFileSync } from 'node:fs';
    const input = readFileSync(0, 'utf8');
    const data = JSON.parse(input.trim().split('\\n').at(-1));
    if (data.input === ${JSON.stringify(idea)} && data.history.length === 0) {
      console.log(JSON.stringify(${JSON.stringify(decision)}));
    } else if (data.input === ${JSON.stringify(followUp)}
      && data.history.some(h => h.role === 'user' && h.text.includes(${JSON.stringify(answer)}))
      && data.history.some(h => h.role === 'assistant' && h.text.includes(${JSON.stringify(decision.body)}))) {
      console.log(JSON.stringify(${JSON.stringify(resolved)}));
    } else process.exitCode = 9;
  `);
  await writeFile(config, JSON.stringify([
    { id: 'fixture', label: '本地测试 CLI', command: process.execPath, args: [fake] }
  ]));

  const probe = createServer().listen(0, host);
  await once(probe, 'listening');
  const { port } = probe.address();
  await new Promise(resolve => probe.close(resolve));
  const base = 'http://' + host + ':' + port;
  child = spawn(process.execPath, [server], {
    cwd: dir, stdio: ['ignore', 'pipe', 'pipe'],
    env: {
      PATH: dir, HOME: dir, TMPDIR: dir, PORT: String(port), MIXWORK_DATA: join(dir, 'data'),
      MIXWORK_SEED: '0', MIXWORK_PROVIDERS_FILE: config, MIXWORK_CLI_TIMEOUT_MS: '4000'
    }
  });
  closed = once(child, 'close');
  let diagnostic = '';
  child.stderr.setEncoding('utf8').on('data', data => { diagnostic += data; });
  const started = await Promise.race([
    once(child.stdout, 'data', {signal: AbortSignal.timeout(5000)}),
    closed.then(() => null)
  ]);
  assert.ok(started, 'Service exited before startup: ' + diagnostic);

  const request = (path, options = {}) => fetch(base + path, { signal: AbortSignal.timeout(5000), ...options });
  async function api(path, body, status = 200, origin = base) {
    const headers = {origin, 'content-type': 'application/json', 'x-mixwork': '1'};
    const response = await request('/api/' + path, body === undefined ? {headers} :
      {headers, method: 'POST', body: JSON.stringify(body)});
    const data = await response.json();
    assert.equal(response.status, status, path + ': ' + JSON.stringify(data));
    return data;
  }
  async function waitForState(id, state) {
    const end = Date.now() + 6000;
    while (Date.now() < end) {
      const data = await api('items/' + id);
      if (data.item.state === state) return data;
      assert.notEqual(data.item.state, 'failed', data.item.error + diagnostic);
      await delay(20);
    }
    assert.fail('Timed out waiting for ' + state + ': ' + diagnostic);
  }
  return { request, api, waitForState };
}

test('HTTP accepts only allowed local origins and serves only public assets', async t => {
  const { api, request } = await start(t);
  const root = await request('/');
  assert.match(root.headers.get('content-type'), /text\/html/);
  assert.match(await root.text(), /MixWork/i);
  const payload = {input: idea, nonce: 'origin', provider: 'fixture'};
  await api('submit', payload, 403, 'https://invalid.example');
  await api('export', undefined, 403, 'https://invalid.example');
  const missingHeader = await request('/api/submit', {
    method: 'POST', headers: {'content-type': 'application/json'}, body: JSON.stringify(payload)
  });
  assert.equal(missingHeader.status, 403);
  await missingHeader.text();
  for (const path of ['/server.mjs', '/lib/store.mjs', '/.data/mixwork.sqlite', '/providers.json']) {
    const response = await request(path);
    assert.equal(response.status, 404, path);
    assert.ok((await response.json()).error);
  }
  assert.deepEqual((await api('overview')).items, []);
});

test('HTTP submits via custom CLI, decides, continues, archives, restores and verifies exported events', async t => {
  const { api, request, waitForState } = await start(t);
  const available = await api('providers');
  assert.ok(available.some(p => p.id === 'fixture' && p.available));
  assert.ok(!available.some(p => ['codex', 'claude'].includes(p.id) && p.available));
  const payload = {input: idea, nonce: 'first', provider: 'fixture'};
  const {id} = await api('submit', payload);
  assert.deepEqual(await api('submit', payload), {id});
  const path = 'items/' + id;
  const first = await waitForState(id, 'decision');
  assert.equal(first.runs.length, 1);
  assert.deepEqual(first.item.options, decision.options);
  assert.equal(first.item.question, decision.question);
  assert.ok(first.events.some(e => e.kind === 'cli'));
  assert.deepEqual(first.events.at(-1).detail, decision);

  const next = {...payload, item: id, input: followUp, nonce: 'next'};
  await api('submit', next, 409);
  await api(path + '/decide', {answer});
  assert.deepEqual(await api('submit', next), {id});
  const done = await waitForState(id, 'done');
  assert.equal(done.runs.length, 2);
  assert.deepEqual(done.events.find(e => e.kind === 'decision').detail, {question:decision.question, answer});
  assert.deepEqual(done.events.at(-1).detail, resolved);
  assert.equal(done.item.question, '');

  await api(path + '/archive', {});
  assert.equal((await api(path)).item.archived, 1);
  await api('submit', {...next, nonce: 'archived'}, 409);
  await api(path + '/restore', {});
  assert.equal((await api(path)).item.archived, 0);
  const log = await api('log?q=' + encodeURIComponent('夜班交接验证'));
  assert.equal(log[0].kind, 'restore');
  assert.equal(log[1].kind, 'archive');

  const download = await request('/api/export');
  assert.match(download.headers.get('content-disposition'), /attachment.*\.json/);
  const {verification, events} = await download.json();
  assert.deepEqual(verification, await api('verify'));
  assert.equal(events.filter(e => e.kind === 'output').length, 2);
  assert.equal(events.length, log.length);
  let head = '';
  for (const e of events) {
    assert.equal(e.item, id);
    assert.equal(e.prev, head);
    const fields = [e.item, e.run, e.at, e.actor, e.kind, e.title, e.detail, e.prev];
    head = createHash('sha256').update(JSON.stringify(fields)).digest('hex');
    assert.equal(e.hash, head);
  }
  assert.deepEqual(verification, {ok:true, count:events.length, head});
});
