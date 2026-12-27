import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFile} from 'node:fs/promises'
import {join} from 'node:path'
import {desktop} from './desktop-fixture.mjs'

const options={skip:process.platform==='win32',timeout:60000}
async function submit(page,input,provider='preview'){
  await page.selectOption('[data-model]',provider)
  await page.fill('.composer textarea',input)
  await page.click('.team-toggle')
  await page.click('.send')
}

test('new evidence changes a binding, duplicate evidence cannot renew a seat forever',options,async t=>{
  const {page,client,errors}=await desktop(t)
  const cards=page.locator('.team-card')
  const first='群里有重复通知，想减少打扰。'
  await submit(page,first)
  await cards.first().waitFor()
  const id=page.url().split('#item/')[1]
  const round=async n=>{
    await cards.nth(n-1).waitFor()
    const data=await client.invoke({op:'detail',id})
    return data.events.filter(e=>e.kind==='team_round').at(-1).detail
  }
  assert.equal((await round(1)).reports[0].selection.changed,false)
  await page.reload()
  await submit(page,'订单 A17 改派后又收到两次通知。')
  const learned=await round(2)
  const second=cards.nth(1)
  await second.locator('summary').click()
  const r=learned.reports[0]
  assert.equal(r.selection.initial.skill,'verify')
  assert.equal(r.task.skill,'clarify')
  assert.equal(r.experience.round,1)
  assert.equal(learned.roster[0].credits,2)
  assert.match(await second.locator('.binding-change').innerText(),/改用备选/)
  assert.match(await second.locator('.finding').innerText(),/转交给新负责人/)
  await second.evaluate(el=>el.scrollIntoView({block:'center'}))
  if(process.env.MIXWORK_LEARNING_SCREENSHOT)await page.screenshot({path:process.env.MIXWORK_LEARNING_SCREENSHOT})
  await second.locator('.learning-clue a').click()
  await page.waitForSelector('#event-'+r.experience.evidence+'[open]')
  await page.goBack()
  await page.waitForSelector('.composer')
  for(const [n,status] of [[3,'retained'],[4,'sleeping'],[5,'retired']]){
    await submit(page,first)
    const replay=await round(n)
    assert.equal(replay.roster[0].status,status)
    assert.equal(replay.roster[0].credits,2)
    assert.equal(replay.reports[0].learning,'duplicate')
    assert.equal(replay.samples.length,0)
  }
  await submit(page,'现场又发现一次重复通知')
  const fresh=await round(6)
  assert.equal(fresh.roster[0].status,'trial')
  assert.equal(fresh.reports[0].prior,null)
  assert.equal(fresh.reports[0].experience.round,2)
  await page.setViewportSize({width:390,height:800})
  if(!await second.evaluate(el=>el.open))await second.locator('summary').click()
  assert.ok(await second.evaluate(el=>el.scrollWidth<=el.clientWidth&&document.querySelector('#conversation').scrollWidth<=innerWidth))
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})

const program=String.raw`
const fs=require('node:fs')
const d=JSON.parse(fs.readFileSync(0,'utf8').trim().split('\n').at(-1))
fs.appendFileSync(process.argv[2],JSON.stringify(d)+'\n')
const print=x=>console.log(JSON.stringify(x))
if(d.stage==='plan'){
  const task={key:d.round<=2?'A':'B',focus:'核对提醒优先级',tool:d.round>=4?'results':'input',skill:'verify'}
  if(d.round>=2&&d.round<=4)task.alternatives=[{skill:'challenge',tool:'decisions'}]
  if(d.input==='bad-pair')task.alternatives=[{skill:'clarify',tool:'unapproved'}]
  print({reason:'独立核对',members:[task]})
}else if(d.stage==='member'){
  const tool=d.task.tool
  print({finding:'核对记录',quote:tool==='decisions'?'human-only':d.records[0].text,
    nominate:d.task.key,next:tool+'-private-note',dissent:''})
}else if(d.stage==='deliver'){
  const q=d.round===1?{question:'如何取舍？',options:['human-only','plan B']}:{}
  print({title:'核对优先级',summary:'已复核',body:'result-only',...q})
}else if(d.stage==='review'){
  print({accept:d.input!=='reject',reason:'检查完毕',useful:d.round===2?[]:[d.owner],next:'lead-only'})
}`

test('only eligible pairs are used, decisions reset ranking and member input is scoped',options,async t=>{
  const {page,client,dir,errors}=await desktop(t,program)
  const calls=async()=> (await readFile(join(dir,'calls'),'utf8')).trim().split('\n').map(line=>JSON.parse(line))
  const send=async input=>submit(page,input,'fixture')
  await send('input-only')
  await page.waitForSelector('.choices')
  const id=page.url().split('#item/')[1]
  await page.click('[data-opt="0"]')
  await page.click('.choices .primary')
  for(const round of [2,3,4,5]){
    await send('input-only-'+round)
    await page.locator('.team-card').nth(round-1).waitFor()
  }
  const log=await calls()
  const plans=log.filter(d=>d.stage==='plan')
  const members=log.filter(d=>d.stage==='member')
  assert.equal(log.length,20)
  assert.deepEqual(plans[1].experience,[])
  assert.equal(plans[2].experience[0].stats.score,-1)
  assert.equal(members[1].memory.note,undefined)
  assert.deepEqual(members.map(m=>m.task.tool),['input','input','decisions','decisions','results'])
  assert.equal(members[2].memory,null)
  assert.equal(members[3].experience.check,'decisions-private-note')
  assert.equal(members[4].experience,null)
  for(const member of members){
    const raw=JSON.stringify(member)
    assert.doesNotMatch(raw,/lead-only/)
    if(member.task.tool!=='input')assert.doesNotMatch(raw,/input-only|input-private-note/)
    if(member.task.tool!=='results')assert.doesNotMatch(raw,/result-only/)
    if(member.task.tool!=='decisions')assert.doesNotMatch(raw,/human-only|decisions-private-note/)
  }
  const rounds=async()=> (await client.invoke({op:'detail',id})).events.filter(e=>e.kind==='team_round')
  const committed=await rounds()
  assert.deepEqual(committed.map(e=>e.detail.reports[0].learning),['useful','miss','useful','duplicate','context'])
  for(const input of ['reject','bad-pair']){
    await send(input)
    await page.locator('.notice.failed').nth(input==='reject'?0:1).waitFor()
  }
  assert.equal((await calls()).length,25)
  assert.equal((await rounds()).length,5)
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})
