import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFile} from 'node:fs/promises'
import {join} from 'node:path'
import {desktop} from './desktop-fixture.mjs'

const opts={skip:process.platform==='win32',timeout:60000}
async function send(page,text,provider='preview'){
  await page.selectOption('[data-model]',provider)
  await page.fill('.composer textarea',text)
  const button=page.locator('.team-toggle')
  assert.equal(await button.getAttribute('aria-pressed'),'false')
  await button.click()
  assert.match(await page.locator('.team-hint').innerText(),provider==='preview'?/0 次/:/6 次/)
  await page.click('.send')
}
test('local round creates, promotes, sleeps, retires and can start without members',opts,async t=>{
  const {page,client,errors}=await desktop(t)
  const input='群里提醒太多，合并重复通知时怎样避免漏掉重要交接？'
  await send(page,input)
  const cards=page.locator('.team-card')
  await cards.first().waitFor()
  await cards.first().locator('summary').click()
  assert.equal(await page.locator('.seat-trial').count(),2)
  assert.equal(await page.locator('.team-name em').count(),1)
  const id=page.url().split('#item/')[1]
  const rounds=async()=> (await client.invoke({op:'detail',id})).events.filter(e=>e.kind==='team_round')
  const first=(await rounds())[0].detail
  assert.equal(first.calls,0)
  assert.equal(first.owner,'打扰来源')
  if(process.env.MIXWORK_TEAM_SCREENSHOT){
    await cards.first().evaluate(el=>el.scrollIntoView({block:'center'}))
    await page.screenshot({path:process.env.MIXWORK_TEAM_SCREENSHOT})
  }
  await page.locator('.team-proof').first().click()
  await page.waitForSelector('.event-detail[open]')
  await page.reload()
  await page.waitForSelector('.composer')
  for(const [n,idea,expected] of [
    [2,input,'trial'],
    [3,'夜班发现同一任务重复提醒三次，仍漏掉一条交接。','retained'],
    [4,'请整理今天的记录','sleeping'],
    [5,'今天先到这里','retired'],
    [6,'重新检查打扰来源','trial']
  ]){
    await send(page,idea)
    await cards.nth(n-1).waitFor()
    const state=(await rounds()).at(-1).detail
    assert.equal(state.round,n)
    assert.equal(state.roster[0].status,expected)
    if(n===5){assert.equal(state.owner,null);assert.equal(state.handoff.length,2)}
    if(n===6)assert.equal(state.reports[0].prior,null)
  }
  for(const width of [1080,800,390]){
    await page.setViewportSize({width,height:840})
    assert.ok(await page.evaluate(()=>['.composer','#conversation'].every(sel=>{
      const el=document.querySelector(sel);return el.scrollWidth<=el.clientWidth
    })))
  }
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})

const program=String.raw`
const fs=require('node:fs')
const d=JSON.parse(fs.readFileSync(0,'utf8').trim().split('\n').at(-1))
fs.appendFileSync(process.argv[2],JSON.stringify(d)+'\n')
const print=x=>console.log(JSON.stringify(x))
switch(d.stage){
  case 'plan': print({reason:'三项需要独立核查的风险',members:['A','B','C'].map((key,i)=>({
    key,focus:'独立核对'+key,tool:d.input==='wrongTool'?'outside':'input',skill:['verify','challenge','compare'][i]
  }))});break
  case 'member':
    if(d.input==='hang')setTimeout(()=>{},40000)
    else print({finding:'核对完成'+d.task.key,quote:d.input==='forged'?'无此证据':d.input,nominate:'B',dissent:'注意可能遗漏',next:'收到补充材料再验证'})
    break
  case 'deliver': print({body:'汇总建议，仍有遗漏风险',title:'合并通知',summary:'先检查交接记录',question:'是否接受延迟？',options:['是','否']});break
  case 'review':print({accept:d.input!=='reject',reason:'独立检查',useful:['B','C'],next:'收到签收记录'});break
  default:throw Error('unexpected step')
}`

test('real CLI transport scopes inputs, limits calls, enforces review and lets a person decide',opts,async t=>{
  const {page,client,dir,errors}=await desktop(t,program)
  const records=async()=> (await readFile(join(dir,'calls'),'utf8')).trim().split('\n').map(s=>JSON.parse(s))
  await send(page,'群里有重复提醒','fixture')
  await page.waitForSelector('.choices')
  const inputs=await records()
  assert.deepEqual(inputs.map(x=>x.stage),['plan','member','member','member','deliver','review'])
  assert.ok(inputs.slice(1,4).every(d=>!d.reports&&d.memory===null))
  assert.equal(inputs[4].owner,'B')
  await page.click('.team-card summary')
  assert.equal(await page.locator('.seat-trial').count(),2)
  assert.equal(await page.locator('.seat-retired').count(),1)
  await page.click('[data-opt="1"]')
  await page.click('.choices .primary')
  await page.waitForSelector('.composer textarea')
  await send(page,'补充夜班证据','fixture')
  await page.waitForSelector('.choices')
  const follow=(await records()).slice(6)
  assert.equal(follow[2].memory.key,'B')
  assert.equal(follow[1].memory,null)
  assert.match(follow[0].decisions[0].text,/否/)
  for(const [input,count] of [['wrongTool',1],['forged',2],['reject',6],['hang',2]]){
    const before=(await records()).length
    await page.click('#library a[href="#home"]')
    await page.waitForSelector('.welcome')
    await send(page,input,'fixture')
    if(input==='hang'){
      for(let i=0;i<120&&(await records()).length-before<2;i++)await page.waitForTimeout(40)
      await page.click('[data-act="cancel"]')
      await page.waitForSelector('.notice.cancelled')
    }else await page.waitForSelector('.notice.failed')
    assert.equal(await page.locator('.team-card').count(),0)
    assert.equal((await records()).length-before,count)
  }
  await client.invoke({op:'watch_check'})
  const audit=await client.invoke({op:'watch'})
  assert.equal(audit.counts.verified,2)
  assert.equal(audit.cases.length,3)
  assert.ok(audit.cases.every(c=>c.state==='partial'))
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})

