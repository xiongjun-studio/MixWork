import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile, access } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { listProviders, runProvider } from '../lib/providers.mjs';

// PATH never contains the installed model CLIs in these tests.
async function fixture(t) {
  const dir = await mkdtemp(join(tmpdir(), 'mixwork-provider-test-'));
  for (const key of ['HOME', 'USERPROFILE', 'PATH', 'CLAUDE_CONFIG_DIR', 'MIXWORK_CLAUDE_EFFORT', 'MIXWORK_PROVIDERS_FILE', 'MIXWORK_CLI_TIMEOUT_MS']) {
    const prior = process.env[key];
    delete process.env[key];
    t.after(() => prior == null ? delete process.env[key] : process.env[key] = prior);
  }
  process.env.PATH = dir;
  process.env.HOME = process.env.USERPROFILE = dir;
  process.env.CLAUDE_CONFIG_DIR = dir;
  t.after(() => rm(dir, { recursive: true, force: true }));
  return {
    dir,
    async cli(name, code) {
      const path = join(dir, name);
      const prefix = '#!' + process.execPath + '\nconst input = require("node:fs").readFileSync(0, "utf8");\n';
      await writeFile(path, prefix + code, { mode: 0o700 });
      return path;
    },
    async configure(rows) {
      const file = join(dir, 'providers.json');
      await writeFile(file, JSON.stringify(rows));
      process.env.MIXWORK_PROVIDERS_FILE = file;
    }
  };
}

test('discover commands without running them, reject arbitrary commands and duplicate IDs', async t => {
  const f = await fixture(t);
  assert.deepEqual((await listProviders()).map(p => p.available), [false, false]);
  const command = await f.cli('codex', 'throw Error("fixture");');
  await f.configure([{ id: 'codex', label: 'dup', command }]);
  const providers = await listProviders();
  assert.deepEqual(providers.map(p => p.available), [true, false, false]);
  assert.ok(!JSON.stringify(providers).includes(command));
  await assert.rejects(runProvider({ provider: command, prompt: 'x' }), /未找到/);
});

for (const provider of ['codex', 'claude']) {
  test(provider + ' consumes only final model text, preserving prompt and excluding internal events', async t => {
    const f = await fixture(t);
    const prompt = '分析中文内容 🔍\n$(literal); -n';
    const expected = JSON.stringify({ body: prompt });
    const events = provider === 'codex'
      ? [{ type: 'turn.started' },
         { type: 'item.completed', item: { type: 'reasoning', text: 'hidden' } },
         { type: 'item.completed', item: { type: 'agent_message', text: expected } },
         { type: 'turn.completed' }]
      : [{ type: 'system', subtype: 'init', model: 'glm-5.4[1m]', apiKeySource: 'hidden' },
         { type: 'assistant', message: { model: 'hidden', content: [{ type: 'thinking', thinking: 'hidden' }] } },
         { type: 'assistant', message: { model: 'glm-5.4', content: [{ type: 'text', text: expected }] } },
         { type: 'result', subtype: 'success', result: expected }];
    const flags = provider === 'codex'
      ? ['--ephemeral', 'read-only', '--ignore-user-config', 'features.shell_tool=false']
      : ['--tools', '', '--safe-mode', '--strict-mcp-config', '--restricted'];
    const stream = events.map(row => JSON.stringify(row)).join('\n');
    await f.cli(provider, [
      'const args = process.argv.slice(2);',
      'if (!' + JSON.stringify(flags) + '.every(flag => args.includes(flag))) process.exit(3);',
      'if (input !== ' + JSON.stringify(prompt) + ' || args.includes(input)) process.exit(4);',
      'const stream = Buffer.from(' + JSON.stringify(stream) + ');',
      'const cut = stream.indexOf("中") + 1;',
      'process.stdout.write(stream.subarray(0, cut));',
      'setTimeout(() => process.stdout.write(stream.subarray(cut)), 20);'
    ].join('\n'));
    const audit = [];
    assert.equal(await runProvider({ provider, prompt, onEvent: e => audit.push(e) }), expected);
    assert.ok(audit.length >= 3);
    assert.ok(audit.every(event => event.kind === 'cli'));
    assert.doesNotMatch(JSON.stringify(audit), /hidden|literal/);
    assert.match(audit.at(-1).detail, /耗时 \d+ 毫秒/);
    if (provider === 'claude') {
      assert.match(audit[1].detail, /会话模型 glm-5\.4\[1m\]/);
      assert.match(audit.at(-1).detail, /回复模型 glm-5\.4 ·/);
    }
  });
}

test('third-party stdin and args stay literal, temporary working directory is removed', async t => {
  const f = await fixture(t);
  const command = await f.cli('trusted-model', `
    process.stdout.write(JSON.stringify({
      input, args: process.argv.slice(2), cwd: process.cwd(),
      hasConfig: Boolean(process.env.MIXWORK_PROVIDERS_FILE)
    }));
  `);
  const args = ['--read-only', '$(echo injected)', 'foo; bar'];
  await f.configure([{ id: 'example', label: 'Example', command, args }]);
  assert.equal((await listProviders()).at(-1).available, true);
  const result = JSON.parse(await runProvider({ provider: 'example', prompt: 'hello' }));
  assert.deepEqual(result.args, args);
  assert.equal(result.input, 'hello');
  assert.equal(result.hasConfig, false);
  assert.notEqual(result.cwd, process.cwd());
  await assert.rejects(access(result.cwd), { code: 'ENOENT' });
});

test('diagnostics and tool parameters never enter the audit stream', async t => {
  const f = await fixture(t);
  const audit = [];
  const run = () => runProvider({ provider: 'codex', prompt: 'x', onEvent: e => audit.push(e) });
  await f.cli('codex', 'console.error("401 hidden-value");process.exitCode=1;');
  await assert.rejects(run(), err => /登录/.test(err.message) && !err.message.includes('hidden'));
  await f.cli('codex', 'console.log(JSON.stringify({type:"item.started",item:{type:"command_execution",command:"hidden"}}));');
  await assert.rejects(run(), /工具/);
  assert.doesNotMatch(JSON.stringify(audit), /hidden/);
});

test('excess output, deadline and cancellation all stop the CLI', async t => {
  const f = await fixture(t);
  const command = await f.cli('slow', `
    if (input === 'big') process.stdout.write('x'.repeat(2200000));
    else { process.stdout.write('ok'); setInterval(() => {}, 1000); }
  `);
  await f.configure([{ id: 'slow', label: 'Slow', command }]);
  await assert.rejects(runProvider({ provider: 'slow', prompt: 'big' }), /超过/);
  const controller = new AbortController();
  await assert.rejects(runProvider({
    provider: 'slow', prompt: 'wait', signal: controller.signal,
    onEvent(e) { if (e.title === '收到输出') controller.abort(); }
  }), { name: 'AbortError' });
  process.env.MIXWORK_CLI_TIMEOUT_MS = '50';
  await assert.rejects(runProvider({ provider: 'slow', prompt: 'wait' }), /超时/);
});

test('Claude retains restricted mode and can load its own gateway by file path only', async t => {
  const f = await fixture(t);
  const settings = join(f.dir, 'settings.json');
  const audit = [];
  await f.cli('claude', `
    const args=process.argv.slice(2);
    if (!['--safe-mode','--restricted','--strict-mcp-config'].every(flag=>args.includes(flag))
        || args[args.indexOf('--tools')+1]!=='' || args.join(' ').includes('secret-fixture')) process.exit(2);
    const hasSettings=args.includes('--settings');
    console.log(JSON.stringify({type:'system',subtype:'init',model:'https://secret-fixture@host'}));
    console.log(JSON.stringify({type:'assistant',message:{model:'sk-secret-fixture',content:[{type:'text',text:'hidden'}]}}));
    if (hasSettings && args[args.indexOf('--settings')+1]!==require('node:path').join(process.env.CLAUDE_CONFIG_DIR,'settings.json')) process.exit(3);
    console.log(JSON.stringify({type:'result',subtype:'success',is_error:false,result:hasSettings?'gateway':'default'}));
  `);
  const run = () => runProvider({provider:'claude', prompt:'test',onEvent:e=>audit.push(e)});
  assert.equal(await run(), 'default');
  await writeFile(settings, JSON.stringify({env:{ANTHROPIC_AUTH_TOKEN:'secret-fixture'}}));
  assert.equal(await run(), 'gateway');
  assert.doesNotMatch(JSON.stringify(audit), /secret-fixture|settings.json|会话模型|回复模型/);
});

test('Claude expired sessions are classified without logging private diagnostic details', async t => {
  const f = await fixture(t);
  await f.cli('claude', `
    console.log(JSON.stringify({type:'result',subtype:'success',is_error:true,
      session_id:'redacted-429',result:'Failed to authenticate: OAuth session expired and could not be refreshed private-data'}));
    process.exitCode=1;
  `);
  const audit=[];
  await assert.rejects(runProvider({provider:'claude',prompt:'test',onEvent:e=>audit.push(e)}),
    err=>/登录会话已过期/.test(err.message) && !err.message.includes('private-data'));
  assert.doesNotMatch(JSON.stringify(audit), /private-data/);
});

test('Claude effort is opt-in, validated, and separate from the model setting', async t => {
  const f = await fixture(t);
  await f.cli('claude', `
    const args=process.argv.slice(2);
    if (args.includes('--model') || process.env.MIXWORK_CLAUDE_EFFORT) process.exit(2);
    const result=args.includes('--effort') ? args[args.indexOf('--effort')+1] : 'default';
    console.log(JSON.stringify({type:'result',subtype:'success',result}));
  `);
  const run = () => runProvider({provider:'claude', prompt:'test'});
  assert.equal(await run(), 'default');
  process.env.MIXWORK_CLAUDE_EFFORT = 'low';
  assert.equal(await run(), 'low');
  process.env.MIXWORK_CLAUDE_EFFORT = '--tools';
  await assert.rejects(run(), /MIXWORK_CLAUDE_EFFORT/);
});

test('user configuration loads without an environment override and limits web access', async t => {
  const f = await fixture(t);
  const command = await f.cli('local-cli', 'process.stdout.write(input)');
  const cli = { id:'internal', label:'内部', command, args:['private-value'], structured:false };
  await mkdir(join(f.dir, '.mixwork'));
  await writeFile(join(f.dir, '.mixwork', 'providers.json'), JSON.stringify([
    cli, {...cli,id:'off',label:'停用',enabled:false},
    {...cli,id:'desktop',label:'桌面',protocol:'mixwork.provider/v1'}
  ]));
  const models = (await listProviders()).slice(2);
  assert.deepEqual(models.map(m=>m.available), [true,false,false]);
  assert.ok(models.every(m=>m.fromFile && !m.structured));
  assert.ok(!JSON.stringify(models).includes(command));
  assert.doesNotMatch(JSON.stringify(models), /private-value/);
  assert.equal(await runProvider({provider:'internal',prompt:'你好'}),'你好');
  for (const provider of ['off','desktop']) {
    await assert.rejects(runProvider({provider,prompt:'x'}), /已停用或需要桌面版/);
  }
  await f.configure([{...cli,timeoutSeconds:0}]);
  const broken = await listProviders();
  assert.deepEqual(broken.slice(2).map(m=>m.id), ['providers-file']);
  assert.doesNotMatch(JSON.stringify(broken), /private-value/);
});

test('a bare Node runtime cannot consume a chat as JavaScript', async t => {
  const f = await fixture(t);
  for (const args of [[], ['-'], ['relative.js'], [join(f.dir,'missing.js')]]) {
    await f.configure([{id:'node-cli', label:'Node', command:process.execPath, args}]);
    assert.equal((await listProviders()).at(-1).available,false);
    await assert.rejects(runProvider({provider:'node-cli',prompt:'hello'}), /Node.js/);
  }
});
