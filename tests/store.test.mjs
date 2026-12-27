import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Store } from '../lib/store.mjs';

// Reopening the same file simulates a process restart. Never open the app database.
function isolatedDatabase(t) {
  const dir = mkdtempSync(join(tmpdir(), 'mixwork-store-'));
  let current;
  t.after(() => {
    current?.db.close();
    rmSync(dir, { recursive: true, force: true });
  });
  return () => {
    current?.db.close();
    current = new Store(join(dir, 'test.db'), { seed: false });
    return current;
  };
}

const request = (nonce, input = '核对两次提醒是否来自同一任务', item = null) =>
  ({ nonce, input, item, provider: 'test-cli' });
const result = {
  title: '核对重复提醒', summary: '先回放一条提醒', body: '请对照发送时间与事件编号。',
  question: '', options: []
};
const kinds = (store, id) => store.detail(id).events.map(event => event.kind);

test('requests deduplicate by channel and nonce across restarts; conflicting replay changes nothing', t => {
  const reopen = isolatedDatabase(t);
  let store = reopen();
  const payload = request('same');
  const id = store.submit(payload);
  const before = store.verify();
  store = reopen();
  assert.equal(store.submit(payload), id);
  assert.throws(() => store.submit({ ...payload, input: '另一个请求' }), { status: 409 });
  assert.throws(() => store.submit({ ...payload, provider: 'other' }), { status: 409 });
  assert.deepEqual(store.verify(), before);
  assert.equal(store.detail(id).runs.length, 1);
  const otherId = store.submit(payload, 'mail');
  assert.notEqual(otherId, id);
  assert.equal(store.item(otherId).channel, 'mail');
  assert.equal(store.list().length, 2);
});

test('restart marks an interrupted run failed once and preserves unclaimed work', t => {
  const reopen = isolatedDatabase(t);
  let store = reopen();
  const id = store.submit(request('running'));
  const next = store.submit(request('next'));
  const interrupted = store.claim();
  assert.equal(interrupted.item, id);
  assert.equal(store.item(id).state, 'running');
  store = reopen();
  assert.equal(store.item(id).state, 'failed');
  assert.equal(store.detail(id).runs[0].status, 'failed');
  assert.ok(store.item(id).error);
  assert.equal(store.item(next).state, 'queued');
  const checkpoint = store.verify();
  store = reopen();
  store.tx(() => store.finish(interrupted, 'done', '', result, '迟到结果'));
  assert.deepEqual(store.verify(), checkpoint);
  assert.deepEqual(kinds(store, id), ['input', 'queued', 'start', 'failed']);
  assert.equal(store.claim().item, next);
  assert.equal(store.claim(), undefined);
});

test('only the first completion is committed, with separate raw and structured results', t => {
  const store = isolatedDatabase(t)();
  const id = store.submit(request('first'));
  const run = store.claim();
  store.tx(() => store.finish(run, 'done', '', result, '原始输出'));
  const checkpoint = store.verify();
  store.tx(() => store.finish(run, 'done', '', { ...result, title: '迟到结果' }, '重复输出'));
  const {item, runs, events} = store.detail(id);
  assert.equal(item.title, result.title);
  assert.equal(item.state, 'done');
  assert.equal(runs.length, 1);
  assert.equal(events.at(-2).detail, '原始输出');
  assert.deepEqual(events.at(-1).detail, result);
  assert.deepEqual(checkpoint, { ok: true, count: events.length, head: events.at(-1).hash });
  assert.deepEqual(store.verify(), checkpoint);
  assert.throws(() => store.cancel(id), {status: 409});
});

test('recent filters case-insensitively, includes item-only events and paginates without overlap', t => {
  const store = isolatedDatabase(t)();
  for (let n = 0; n < 42; n++) store.submit(request('batch-' + n, '记录 ' + n));
  const id = store.submit(request('unique', '检查 MixWork 归档'));
  store.cancel(id);
  store.archive(id, true);
  const limit = Number.MAX_SAFE_INTEGER;
  const matches = store.recent(limit, 'mixwork');
  assert.deepEqual(matches.map(e => e.seq), store.detail(id).events.map(e => e.seq).reverse());
  assert.equal(matches[0].kind, 'archive');
  assert.equal(matches[0].run, null);
  assert.deepEqual(store.recent(limit, '没有这条记录'), []);
  const first = store.recent(limit, '');
  assert.equal(first.length, 80);
  const second = store.recent(first.at(-1).seq, '');
  const all = [...first, ...second];
  assert.ok(second.length);
  assert.ok(all.every((event, i) => i === 0 || event.seq < all[i-1].seq));
  assert.equal(all.length, store.verify().count);
});

test('archive and restore are idempotent and protect the archived thread from writes', t => {
  const store = isolatedDatabase(t)();
  const id = store.submit(request('idea'));
  assert.throws(() => store.archive(id, true), {status: 409});
  const run = store.claim();
  assert.throws(() => store.archive(id, true), {status: 409});
  store.tx(() => store.finish(run, 'done', '', result));
  store.archive(id, true);
  store.archive(id, true);
  assert.equal(store.item(id).archived, 1);
  const followup = request('again', '为什么这样判断？', id);
  assert.throws(() => store.submit(followup), {status: 409});
  store.archive(id, false);
  store.archive(id, false);
  assert.equal(store.item(id).archived, 0);
  assert.deepEqual(kinds(store, id).slice(-2), ['archive', 'restore']);
  assert.equal(store.submit(followup), id);
  assert.equal(store.detail(id).runs.length, 2);
  assert.equal(store.verify().ok, true);
});

test('human decision is required once, stored verbatim and available in follow-up history', t => {
  const store = isolatedDatabase(t)();
  const id = store.submit(request('conflict'));
  const run = store.claim();
  const decision = { ...result, question: '谁可接收提醒？', options: ['值班成员', '所有人'] };
  store.tx(() => store.finish(run, 'done', '', decision));
  assert.equal(store.item(id).state, 'decision');
  assert.deepEqual(store.item(id).options, decision.options);
  const followup = request('continue', '下一步如何验证？', id);
  assert.throws(() => store.submit(followup), {status: 409});
  assert.throws(() => store.decide(id, '  '), {status: 400});
  assert.throws(() => store.decide(id, '长'.repeat(4001)), {status: 400});
  const answer = '只给主动订阅的当班成员';
  store.decide(id, answer);
  assert.throws(() => store.decide(id, answer), {status: 409});
  assert.equal(store.item(id).state, 'done');
  assert.equal(store.item(id).question, '');
  assert.deepEqual(store.item(id).options, []);
  const final = store.detail(id).events.at(-1);
  assert.equal(final.kind, 'decision');
  assert.deepEqual(final.detail, {question: decision.question, answer});
  assert.equal(store.submit(followup), id);
  const history = store.history(store.claim());
  assert.ok(history.some(h => h.role === 'user' && h.text.includes(answer)));
  assert.ok(!history.some(h => h.text === followup.input));
});

test('cancel works before and after claim; a late response cannot overwrite the next run', t => {
  const store = isolatedDatabase(t)();
  const id = store.submit(request('idea'));
  const queued = store.detail(id).runs[0];
  assert.equal(store.cancel(id), queued.id);
  assert.equal(store.claim(), undefined);
  store.submit(request('second', '检查提醒', id));
  const active = store.claim();
  assert.equal(store.cancel(id), active.id);
  assert.equal(store.item(id).state, 'cancelled');
  assert.throws(() => store.cancel(id), {status: 409});
  store.submit(request('third', '检查签收', id));
  const next = store.claim();
  const checkpoint = store.verify();
  store.tx(() => store.finish(active, 'done', '', result, '已取消的输出'));
  assert.deepEqual(store.verify(), checkpoint);
  assert.equal(store.item(id).state, 'running');
  assert.equal(kinds(store, id).filter(kind => kind === 'cancelled').length, 2);
  store.tx(() => store.finish(next, 'done', '', result));
  assert.equal(store.item(id).state, 'done');
});

test('invalid submissions and busy conflicts leave no partial event or request behind', t => {
  const store = isolatedDatabase(t)();
  for (const input of ['', '\t ', undefined, 1, '长'.repeat(20001)]) {
    assert.throws(() => store.submit({...request('idea'), input}), {status:400});
  }
  for (const nonce of ['', null, false, 'n'.repeat(161)]) {
    assert.throws(() => store.submit(request(nonce)), {status:400});
  }
  assert.throws(() => store.submit(request('idea', '追问', 'absent')), {status:404});
  assert.deepEqual(store.verify(), {ok:true, count:0, head:''});
  assert.deepEqual(store.list(), []);
  const id = store.submit(request('idea', '好'.repeat(20000)));
  const checkpoint = store.verify();
  assert.throws(() => store.submit(request('busy', '继续', id)), {status:409});
  assert.deepEqual(store.verify(), checkpoint);
});

test('events are append-only and failed transactions roll back without breaking the chain', t => {
  const store = isolatedDatabase(t)();
  const id = store.submit(request('integrity'));
  const checkpoint = store.verify();
  assert.throws(() => store.run("UPDATE events SET title = 'edited'"), /append only/);
  assert.throws(() => store.run('DELETE FROM events'), /append only/);
  assert.throws(() => store.tx(() => {
    store.log(id, null, '测试', 'temporary', '应回滚');
    throw new Error('rollback');
  }), /rollback/);
  assert.deepEqual(store.verify(), checkpoint);
});

test('verification flags the first bad digest even when its predecessor matches', t => {
  const store = isolatedDatabase(t)();
  const id = store.submit(request('corrupt'));
  const {count, head} = store.verify();
  const row = store.run(
    'INSERT INTO events (item,at,actor,kind,title,detail,prev,hash) VALUES (?,?,?,?,?,?,?,?)',
    id, Date.now(), '测试', 'sample', '损坏的样本', '{}', head, 'bad-digest'
  );
  assert.deepEqual(store.verify(), {ok:false, count, broken:row.lastInsertRowid});
});

test('cancelled and failed turns never become new model instructions, but stay searchable', t => {
  const store = isolatedDatabase(t)();
  const id = store.submit(request('stop', '未确认的旧指令'));
  store.cancel(id);
  store.submit(request('error', '模型未收到的资料', id));
  const run = store.claim();
  assert.equal(run.status, 'running');
  store.tx(() => store.finish(run, 'failed', '模拟失败'));
  store.submit(request('new', '仅针对本次内容分析', id));
  assert.deepEqual(store.history(store.claim()), []);
  assert.equal(store.recent(Number.MAX_SAFE_INTEGER, '模型未收到的资料').length, 1);
  assert.equal(store.verify().ok, true);
});

test('attachment ranges preserve the exact message and protect idempotent sends',t=>{
  const store=isolatedDatabase(t)()
  const args={...request('with-files','确认💬'),attachments:[{name:'决议.md',text:'更新💡\n两周内确认'}]}
  const id=store.submit(args)
  const {events,runs}=store.detail(id)
  const {text,attachments}=events[0].detail
  const {start,end}=attachments.files[0]
  assert.equal(text.slice(0,attachments.messageEnd),args.input)
  assert.equal(text.slice(start,end),args.attachments[0].text)
  assert.equal(runs[0].input,text)
  assert.equal(store.submit(args),id)
  assert.throws(()=>store.submit({...args,input:text,attachments:[]}),/请求编号/)
  for(const attachments of [null,Array(9).fill(args.attachments[0]),[{name:'../路径',text:'x'}],[{name:'x',text:'x'.repeat(20000)}]]){
    assert.throws(()=>store.submit({...args,nonce:'invalid',attachments}),/附件/)
  }
  assert.equal(store.verify().ok,true)
})
