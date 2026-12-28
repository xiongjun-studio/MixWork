import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFile} from 'node:fs/promises'
import {join} from 'node:path'
import {desktop} from './desktop-fixture.mjs'

const opts={skip:process.platform==='win32',timeout:60000}
async function round(page,client,input,provider='preview'){
  await page.selectOption('[data-model]',provider)
  const i=await page.locator('.team-card').count()
  await page.fill('.composer textarea',input)
  await page.click('.team-toggle')
  await page.click('.send')
  const card=page.locator('.team-card').nth(i)
  await card.waitFor()
  const id=page.url().split('#item/')[1].split('/')[0]
  const thread=await client.invoke({op:'detail',id})
  const event=thread.events.filter(e=>e.kind==='team_round').at(-1)
  return {id,card,team:event.detail,revision:event.seq}
}
const sheet=(n,except='已撤销')=>'A'+n+' 未签收\nB'+n+' 未签收 '+except+'\nC'+n+' 已签收'

test('a learned skill is tested blind, revised on a counterexample and can be withdrawn by the user',opts,async t=>{
  const {page,client,errors}=await desktop(t)
  const submit=(n,except)=>round(page,client,sheet(n,except))
  const {id,team,revision}=await submit(17)
  const created=team.skillEvents[0]
  assert.equal(created.action,'created')
  assert.equal(created.cases.length,3)
  assert.equal(created.passed,0)
  assert.equal((await submit(17)).team.skillEvents[0].action,'held')
  assert.equal((await submit(18)).team.skillEvents[0].action,'tested')
  await page.reload()
  const enabled=await submit(19)
  assert.equal(enabled.team.skillEvents[0].action,'activated')
  assert.equal(enabled.team.reports[0].skillResult,undefined)
  const active=await submit(20)
  assert.deepEqual(active.team.reports[0].skillResult.lines,[1])
  assert.match(await page.locator('.reply .prose').last().innerText(),/自建技能与独立核对结果一致/)
  await active.card.locator('summary').click()
  await active.card.locator('[data-act="skill-info"]').click()
  await page.locator('.skill-entry').waitFor()
  assert.match(await page.locator('.skill-entry').innerText(),/已启用/)
  await active.card.evaluate(el=>el.scrollIntoView({block:'center'}))
  if(process.env.MIXWORK_SKILL_SCREENSHOT)await page.screenshot({path:process.env.MIXWORK_SKILL_SCREENSHOT})
  const repair=await submit(21,'已作废')
  assert.deepEqual(repair.team.skillEvents.map(e=>e.action),['withdrawn','revised'])
  assert.deepEqual(repair.team.skillEvents[0].test.actual,[1,2])
  assert.deepEqual(repair.team.skillEvents[0].test.expected,[1])
  assert.equal(repair.team.reports[0].skillResult,undefined)
  assert.equal(repair.team.library.entries[0].passed,0)
  assert.deepEqual(repair.team.library.entries[0].rule.except,['已作废','已撤销'])
  assert.equal(repair.team.skillEvents[1].replayed,2)
  await repair.card.locator('summary').click()
  await repair.card.evaluate(el=>el.scrollIntoView({block:'start'}))
  if(process.env.MIXWORK_SKILL_REPAIR)await page.screenshot({path:process.env.MIXWORK_SKILL_REPAIR})
  await assert.rejects(client.invoke({op:'skill_stop',id,provider:'preview',origin:created.origin,revision}),/已变化/)
  await page.click('[data-act="skill-stop"]')
  await page.click('#stopSkill')
  await page.locator('.skill-shelf').waitFor({state:'detached'})
  await page.reload()
  const stopped=await round(page,client,'A22 未签收\nB22 未签收 已撤销\nC22 未签收 已作废')
  assert.equal(stopped.team.library.entries.length,0)
  assert.equal(stopped.team.skillEvents[0].action,'rejected')
  await page.setViewportSize({width:390,height:810})
  await repair.card.locator('summary').click()
  assert.ok(await repair.card.evaluate(el=>el.scrollWidth<=el.clientWidth&&document.querySelector('#conversation').scrollWidth<=innerWidth))
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})

const program=String.raw`
const fs=require('node:fs')
const d=JSON.parse(fs.readFileSync(0,'utf8').trim().split('\n').at(-1))
fs.appendFileSync(process.argv[2],JSON.stringify(d)+'\n')
const reply=x=>console.log(JSON.stringify(x))
if(d.stage==='plan'){
  reply({reason:'核对运行记录',members:[{key:'P'+d.round,focus:'定位需要复查的记录',tool:'input',skill:'verify'}]})
}else if(d.stage==='member'){
  reply({finding:'第一行是异常',quote:d.lineSource.rows[0],selectedLines:[1],dissent:'',next:'检查下一批材料',nominate:d.task.key})
}else if(d.stage==='deliver'){
  reply({title:'检查异常',body:'第一行是异常',summary:'核对完整'})
}else if(d.stage==='review'){
  const p={member:d.owner,name:'复查未解决的错误',reason:'已恢复的记录不再提醒',all:['错误'],except:['已恢复'],hit:[1],miss:[2]}
  const extra=d.input.includes('permission')?{accessRequest:{need:'只读工单',purpose:'核实错误是否已解决'}}:
    {skillProposal:d.input.includes('malformed')?{...p,command:'not-allowed'}:p}
  reply({accept:true,reason:'核实来源',useful:[d.owner],next:'继续核对',...extra})
}`

test('CLI proposals cannot add commands, learn from their own labels, or grant access',opts,async t=>{
  const {page,dir,client,errors}=await desktop(t,program)
  const submit=n=>round(page,client,n+' 错误\n日志 错误 已恢复','fixture')
  const bad=await submit('malformed')
  assert.equal(bad.team.skillEvents[0].action,'rejected')
  assert.equal(bad.team.library.entries.length,0)
  for(const [n,action] of [[1,'created'],[2,'tested'],[3,'activated'],[4,'used'],['permission','requested']]){
    const {team,card}=await submit(n)
    assert.equal(team.skillEvents.at(-1).action,action)
    if(action==='created')assert.match(await card.textContent(),/正例第 1 行，反例第 2 行/)
  }
  await page.waitForSelector('.choices')
  assert.match(await page.locator('.reply').last().innerText(),/不授予访问权限/)
  await page.click('[data-opt="1"]')
  await page.click('.choices .primary')
  const next=await submit('permission again')
  assert.equal(next.team.library.entries.length,0)
  assert.deepEqual(next.team.skillEvents.map(s=>s.action),['expired','rejected'])
  assert.equal(await page.locator('.choices').count(),0)
  const log=(await readFile(join(dir,'calls'),'utf8')).trim().split('\n').map(JSON.parse)
  assert.equal(log.length,28)
  assert.ok(log.filter(x=>x.stage==='member').every(d=>!d.inspection&&!d.library&&!d.skillResult&&!d.selectedLines))
  const deliveries=log.filter(d=>d.stage==='deliver')
  assert.deepEqual(deliveries.map(d=>!!d.reports[0].skillResult),[false,false,false,false,true,true,false])
  assert.ok(deliveries.every(d=>!d.reports[0].selectedLines&&!d.reports[0].inspection))
  assert.deepEqual(log.at(-4).available.sort(),['decisions','input','results'])
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})

test('one click runs a five-round local exercise without changing the selected provider or drafts',opts,async t=>{
  const {page,client,dir,errors}=await desktop(t)
  await page.selectOption('[data-model]','fixture')
  await page.fill('.composer textarea','尚未发送的私人草稿')
  await page.click('#rail [data-act=settings]')
  await page.click('.settings-help summary')
  await page.click('[data-act=skill-demo]')
  await page.waitForSelector('.demo-steps button[data-step="4"][aria-pressed=true]')
  const id=page.url().split('#item/')[1]
  const {item,events,runs}=await client.invoke({op:'detail',id})
  assert.equal(item.channel,'skill_demo')
  assert.equal(item.state,'done')
  assert.equal(runs.length,5)
  assert.ok(runs.every(r=>r.provider==='preview'))
  assert.ok(!JSON.stringify(events).includes('私人草稿'))
  assert.deepEqual(events.filter(e=>e.kind==='team_round').map(e=>e.detail.skillEvents.at(-1).action),
    ['created','tested','activated','used','revised'])
  await assert.rejects(readFile(join(dir,'calls')),e=>e.code==='ENOENT')
  await assert.rejects(client.invoke({op:'submit',item:id,provider:'fixture',input:'blocked',nonce:'x'}),/示例/)
  await page.locator('.team-card[open] [data-act="skill-info"]').first().click()
  await page.waitForSelector('.skill-entry')
  if(process.env.MIXWORK_DEMO_SCREENSHOT){
    await page.evaluate(()=>document.fonts.ready)
    await page.waitForTimeout(180)
    await page.screenshot({path:process.env.MIXWORK_DEMO_SCREENSHOT})
  }
  for(let i=0;i<5;i++){
    await page.click('.demo-steps button[data-step="'+i+'"]')
    assert.equal(await page.locator('.team-card').evaluateAll(els=>els.findIndex(x=>x.open)),i)
  }
  await page.click('#library a[href="#home"]')
  await page.waitForSelector('.welcome')
  assert.equal(await page.locator('.composer textarea').inputValue(),'尚未发送的私人草稿')
  assert.equal(await page.locator('select[data-model]').inputValue(),'fixture')
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})
