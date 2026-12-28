// Run explicitly with `node --test tests/workspace.e2e.mjs`. Requires Chrome and
// either a local Playwright install or the bundled Codex Playwright runtime.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import { homedir, tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
function playwright() {
  try { return require('playwright'); }
  catch (err) {
    if (err.code !== 'MODULE_NOT_FOUND') throw err;
    return require(join(homedir(), '.cache/codex-runtimes/codex-primary-runtime/dependencies/node/node_modules/playwright'));
  }
}

const idea = '把夜班交接整理成一份摘要';
const conflict = '应该给所有人发送摘要吗？';
const answer = '只在成员主动订阅后发送';
const followUp = '怎样验证这次选择？';
const slow = '分析另一组待整理的记录';
const mobileIdea = '整理本周讨论\n列出还需核对的事项';
const replies = {
  [idea]: {title:'夜班交接摘要', body:'先检查上一班留下的未完成事项。'},
  [mobileIdea]: {title:'本周讨论摘要', body:'先逐项确认讨论中的未决问题。'},
  [conflict]: {
    title:'交接摘要的接收范围', body:'需要权衡覆盖率和打扰。',
    question:'谁可以收到摘要？', options:[answer, '向全部成员发送']
  },
  [followUp]: {title:'核对订阅范围', body:'用退出订阅的测试成员核对提醒是否停止。'}
};

async function fixture(t) {
  const dir = await mkdtemp(join(tmpdir(), 'mixwork-workspace-'));
  let service, closed;
  t.after(async () => {
    try {
      if (service && service.exitCode === null && service.signalCode === null) {
        service.kill('SIGTERM');
        const force = setTimeout(() => service.kill('SIGKILL'), 2000);
        try { await closed; } finally { clearTimeout(force); }
      }
    } finally {
      await rm(dir, {recursive:true, force:true});
    }
  });
  const script = join(dir, 'fixture.mjs');
  const config = join(dir, 'providers.json');
  await writeFile(script, `
    import { readFileSync } from 'node:fs';
    const {input, history} = JSON.parse(readFileSync(0, 'utf8').trim().split('\\n').at(-1));
    const replies = ${JSON.stringify(replies)};
    if(input.includes('Invoice WEB-039')) {
      console.log('已读取 WEB-039');
    } else if (input === ${JSON.stringify(slow)}) {
      // Stay in flight until the user presses Cancel.
      setTimeout(() => process.exit(2), 30000);
    } else {
      if (!replies[input]) process.exit(3);
      if (input === ${JSON.stringify(followUp)} &&
          !history.some(h => h.role === 'user' && h.text.includes(${JSON.stringify(answer)}))) process.exit(4);
      console.log(JSON.stringify({question:'', options:[], summary:replies[input].body, ...replies[input]}));
    }
  `);
  await writeFile(config, JSON.stringify([
    {id:'fixture', label:'测试分析器', command:process.execPath, args:[script]}
  ]));
  const probe = createServer().listen(0, '127.0.0.1');
  await once(probe, 'listening');
  const {port} = probe.address();
  await new Promise(resolve => probe.close(resolve));
  const base = 'http://127.0.0.1:' + port;
  service = spawn(process.execPath, [fileURLToPath(new URL('../server.mjs', import.meta.url))], {
    cwd:dir, stdio:['ignore','pipe','pipe'],
    env:{
      PORT:String(port), PATH:dir, HOME:dir, TMPDIR:dir, MIXWORK_SEED:'0',
      MIXWORK_DATA:join(dir, 'data'), MIXWORK_PROVIDERS_FILE:config, MIXWORK_CLI_TIMEOUT_MS:'20000'
    }
  });
  closed = once(service, 'close');
  let errors = '';
  service.stderr.setEncoding('utf8').on('data', chunk => { errors += chunk; });
  const started = await Promise.race([
    once(service.stdout, 'data', {signal:AbortSignal.timeout(5000)}),
    closed.then(() => null)
  ]);
  assert.ok(started && String(started[0]).includes(base), 'Fixture startup failed. ' + errors);
  return base;
}

test('workspace keeps conversations in the main route and preserves their history across navigation', async t => {
  const base = await fixture(t);
  const browser = await playwright().chromium.launch({channel:'chrome', headless:true});
  try {
    const page = await browser.newPage({viewport:{width:1360,height:850}, locale:'zh-CN'});
    page.setDefaultTimeout(10000);
    const errors = [];
    page.on('pageerror', err => errors.push(err.message));
    await page.route('**/*', route =>
      new URL(route.request().url()).origin === base ? route.continue() : route.abort());
    const main = page.locator('main#page');
    const home = main.locator('form[data-form="home"]');
    const reply = main.locator('form[data-form="reply"]');
    const recent = id => page.locator(
      `:is([data-item="${id}"],[href="#item/${id}"]):not(main *):visible`
    ).first();
    const nav = async name => {
      await page.locator(`nav [href="#${name}"]:visible`).first().click();
      await page.waitForURL(base + '/#' + name);
    };
    const post = async (path, button) => {
      const [response] = await Promise.all([
        page.waitForResponse(r => r.url() === base + '/api/' + path && r.request().method() === 'POST'),
        button.click()
      ]);
      const value = await response.json();
      assert.ok(response.ok(), JSON.stringify(value));
      return value.id;
    };
    const submit = async (form, text) => {
      await form.locator('select[data-model]').selectOption('fixture');
      await form.locator('textarea').fill(text);
      const id = await post('submit', form.locator('button[type="submit"],button.primary').first());
      assert.ok(id);
      await page.waitForURL(base + '/#item/' + id);
      await main.getByText(text, {exact:true}).first().waitFor();
      assert.equal(await page.locator('dialog[open]').count(), 0, 'Conversation opened in a modal');
      return id;
    };
    const editableReply = async () => {
      const field = reply.locator('textarea');
      await field.waitFor();
      assert.ok(await field.isEditable(), 'The conversation must allow follow-up messages');
    };
    const act = (id, action) => post('items/' + id + '/' + action, page.locator(`[data-act="${action}"]:visible`).first());

    await page.goto(base);
    const first = await submit(home, idea);
    await main.getByText(replies[idea].body, {exact:true}).first().waitFor();
    await editableReply();
    await recent(first).waitFor();
    const box = await recent(first).boundingBox();
    assert.ok(box && box.x + box.width / 2 < page.viewportSize().width / 3, 'Expected recent items on the left');

    assert.equal(await submit(reply, conflict), first);
    const decision = main.locator('[data-form="decision"]');
    await decision.locator('[data-opt]').filter({hasText:answer}).click();
    await post('items/' + first + '/decide', decision.locator('button[type="submit"],button.primary').first());
    await decision.waitFor({state:'hidden'});
    await editableReply();
    assert.equal(await submit(reply, followUp), first);
    await main.getByText(replies[followUp].body, {exact:true}).first().waitFor();
    await page.reload();
    await page.waitForURL(base + '/#item/' + first);
    for (const text of [idea, answer, followUp, replies[followUp].body]) {
      await main.getByText(text, {exact:true}).first().waitFor();
    }
    await editableReply();
    const infoToggle = main.locator('#openInfo');
    await infoToggle.click();
    assert.equal(await page.locator('#inspector').isVisible(), false);
    await infoToggle.click();
    await page.getByText('记录本次裁决', {exact:true}).first().waitFor();
    await editableReply();
    await page.locator('[data-tab="content"]:visible').first().click();
    await editableReply();
    const inspector = page.locator('#inspector');
    assert.equal(await inspector.isVisible(), false);
    const drafts = new Map([[first, '第一段还没发出的文字']]);
    await reply.locator('textarea').fill(drafts.get(first));

    await nav('home');
    const second = await submit(home, slow);
    assert.notEqual(first, second);
    assert.equal(await inspector.isVisible(), false, 'Submitting an idea reopened the inspector');
    drafts.set(second, '分析期间先写下的问题');
    await reply.locator('textarea').fill(drafts.get(second));
    assert.equal(await reply.locator('button.primary').isEnabled(), false);
    await act(second, 'cancel');
    await page.locator('[data-act="cancel"]:visible').first().waitFor({state:'hidden'});
    await editableReply();
    assert.equal(await reply.locator('button.primary').isEnabled(), true);
    for (const [id, text, absent] of [[first, idea, slow], [second, slow, idea], [first, followUp, slow]]) {
      await recent(id).click();
      await page.waitForURL(base + '/#item/' + id);
      await main.getByText(text, {exact:true}).first().waitFor();
      assert.equal(await main.getByText(absent, {exact:true}).count(), 0);
      await editableReply();
      assert.equal(await reply.locator('textarea').inputValue(), drafts.get(id));
      assert.equal(await inspector.isVisible(), false);
    }

    await act(first, 'archive');
    await home.waitFor();
    await recent(first).waitFor({state:'hidden'});
    await nav('archive');
    await main.locator(`[data-item="${first}"],[href="#item/${first}"]`).first().click();
    await act(first, 'restore');
    await page.waitForURL(base + '/#item/' + first);
    await editableReply();
    await recent(first).waitFor();
    await nav('log');
    for (const id of [first, second]) {
      await main.locator(`[data-item="${id}"],[href^="#item/${id}/event/"]`).first().waitFor();
    }
    const record = main.locator(`[href^="#item/${first}/event/"]`).first();
    const seq = (await record.getAttribute('href')).split('/').at(-1);
    await record.click();
    await inspector.locator(`details#event-${seq}[open]`).waitFor();
    await main.getByText(idea, {exact:true}).first().waitFor();
    await editableReply();
    await nav('home');
    await home.locator('textarea').waitFor();
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
});

test('mobile sends multiline ideas with Enter and switches conversations without opening the inspector', async t => {
  const base = await fixture(t);
  const browser = await playwright().chromium.launch({channel:'chrome', headless:true});
  try {
    const page = await browser.newPage({
      viewport:{width:390, height:844}, isMobile:true, hasTouch:true, locale:'zh-CN'
    });
    page.setDefaultTimeout(10000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.route('**/*', route =>
      new URL(route.request().url()).origin === base ? route.continue() : route.abort());
    const main = page.locator('main#page');
    const menu = main.locator('[data-act="library"]');
    const home = main.locator('form[data-form="home"]');
    const input = home.locator('textarea');
    const submitted = [];
    page.on('request', request => {
      if (request.method() === 'POST' && request.url() === base + '/api/submit') {
        submitted.push(request.postDataJSON().input);
      }
    });
    async function checkLayout(stage) {
      await main.locator('[data-tab="trace"][aria-expanded="false"]').waitFor();
      assert.equal(await page.locator('#inspector').evaluate(el => el.inert), true, stage);
      assert.equal(await main.evaluate(el => el.inert), false, stage);
      const overflow = await page.evaluate(() => {
        const nodes = document.querySelectorAll('html, body, main#page, #conversation, .dock, form.composer');
        return [...nodes].filter(el => el.scrollWidth > el.clientWidth + 1)
          .map(el => [el.id || el.className || el.tagName, el.scrollWidth, el.clientWidth]);
      });
      assert.deepEqual(overflow, [], 'Horizontal overflow at ' + stage);
      const box = await main.locator('form.composer textarea').boundingBox();
      assert.ok(box && box.x >= 0 && box.x + box.width <= 391 && box.y + box.height <= 845, stage);
    }
    async function send(text) {
      const [response] = await Promise.all([
        page.waitForResponse(r => r.url() === base + '/api/submit' && r.request().method() === 'POST'),
        input.press('Enter')
      ]);
      assert.ok(response.ok());
      const {id} = await response.json();
      await page.waitForURL(base + '/#item/' + id);
      await main.getByText(replies[text].body, {exact:true}).waitFor();
      await checkLayout('sent ' + id);
      return id;
    }

    await page.goto(base);
    await input.waitFor();
    await checkLayout('first visit');
    await home.locator('select[data-model]').selectOption('fixture');
    const [firstLine, secondLine] = mobileIdea.split('\n');
    await input.fill(firstLine);
    await input.press('Shift+Enter');
    await page.keyboard.insertText(secondLine);
    assert.equal(await input.inputValue(), mobileIdea);
    assert.deepEqual(submitted, []);
    const first = await send(mobileIdea);

    await menu.tap();
    await page.locator('#library [href="#home"]').tap();
    await input.waitFor();
    await input.fill(idea);
    const second = await send(idea);
    assert.notEqual(first, second);
    assert.deepEqual(submitted, [mobileIdea, idea]);

    await menu.tap();
    await page.locator(`#library [data-item="${first}"]`).tap();
    await page.waitForURL(base + '/#item/' + first);
    await main.getByText(replies[mobileIdea].body, {exact:true}).waitFor();
    await checkLayout('after switching');
    await page.reload();
    await page.waitForURL(base + '/#item/' + first);
    await main.getByText(replies[mobileIdea].body, {exact:true}).waitFor();
    assert.equal(await main.getByText(replies[idea].body, {exact:true}).count(), 0);
    assert.equal(await main.locator('form[data-form="reply"] textarea').isEditable(), true);
    await checkLayout('reload');
    assert.deepEqual(submitted, [mobileIdea, idea]);
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
});

test('web chat reads a PDF locally under CSP, sends only text, and keeps attachments across reload',async t=>{
  const base=await fixture(t)
  const browser=await playwright().chromium.launch({channel:'chrome',headless:true})
  t.after(()=>browser.close())
  const page=await browser.newPage({viewport:{width:390,height:844}})
  page.setDefaultTimeout(10000)
  await page.setContent('<p>Invoice WEB-039</p>')
  const buffer=await page.pdf()
  const outside=[]
  await page.route('**/*',route=>{
    if(new URL(route.request().url()).origin===base)return route.continue()
    outside.push(route.request().url());return route.abort()
  })
  await page.goto(base)
  assert.equal(await page.locator('[data-model] option[value=preview]').count(),0)
  await page.selectOption('[data-model]','fixture')
  await page.setInputFiles('.composer [type=file]',{name:'invoice.pdf',mimeType:'application/pdf',buffer})
  await page.click('[data-file-prompt="0"]')
  await page.click('.composer .send')
  await page.waitForSelector('.reply')
  await page.reload()
  await page.click('.sent-files [data-open-file]')
  assert.match(await page.inputValue('.file-reader textarea'),/Invoice WEB-039/)
  assert.deepEqual(outside,[])
})
