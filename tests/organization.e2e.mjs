import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFile} from 'node:fs/promises'
import {join} from 'node:path'
import {desktop} from './desktop-fixture.mjs'

const opts={skip:process.platform==='win32',timeout:60000}
const header=String.raw`
const fs=require('node:fs')
const d=JSON.parse(fs.readFileSync(0,'utf8').trim().split('\n').at(-1))
fs.appendFileSync(process.argv[2],JSON.stringify(d)+'\n')
const reply=x=>console.log(JSON.stringify(x))
const text=d.input||''
`
const primary=header+String.raw`
if(d.stage==='plan'){
  const seat=key=>({key,focus:'核对'+key,skill:'verify',tool:'input'})
  const members=['甲','乙'].map(seat)
  if(text.includes('超限'))members.push(seat('多余成员'))
  const reserve=seat('复查')
  if(text.includes('越权'))reserve.tool='outside'
  reply({reason:'核对两项证据',issue:'核对签收',criterion:'列出事实',members,reserve})
}else if(d.stage==='member'){
  const split=text.includes('分歧')
  const key=d.task.key, reserve=key==='复查'
  reply({quote:d.records[0].text.slice(0,42),finding:'发现'+key,nominate:reserve?'乙':split?key:'甲',
     dissent:split?'记录有冲突':'',next:'等待新样本'})
}else if(d.stage==='deliver'){
  reply({title:'签收调查',summary:'核对记录',body:'已核对当轮材料。'})
}else if(d.stage==='review'){
  reply({accept:true,reason:'原服务复核',useful:['甲','乙'],next:'待验证',proofId:d.assignment?'P1':undefined,outcome:'wait'})
}else process.exit(2)
`
const secondary=header+String.raw`
if(d.stage!=='review')process.exit(3)
if(text.includes('认证失败')){console.error('unauthorized 401');process.exit(1)}
reply({accept:!text.includes('拒绝'),reason:'另一服务独立复核',useful:d.reports.map(r=>r.task.key),
  next:'下一批复核',outcome:'wait',proofId:d.assignment?'P1':undefined})
`
const logs=async(dir,name)=> (await readFile(join(dir,name),'utf8')).trim().split('\n').map(JSON.parse)
async function post(page,text,review=false){
  await page.selectOption('[data-model]','fixture')
  await page.fill('.composer textarea',text)
  await page.click('.team-toggle')
  assert.equal(await page.inputValue('#teamReviewer'),'')
  if(review){
    await page.selectOption('#teamReviewer','second')
    assert.match(await page.locator('.review-scope').innerText(),/独立复核器/)
  }
  await page.click('.send')
}
const itemId=page=>page.url().split('#item/')[1].split('/')[0]

test('reserve has no vote, second provider is conditional and single-use, decline never falls back',opts,async t=>{
  const {page,client,errors,dir}=await desktop(t,primary,secondary)
  await post(page,'首次材料',true)
  const cards=page.locator('.team-card')
  await cards.first().waitFor()
  const id=itemId(page)
  const inspect=()=>client.invoke({op:'detail',id})
  const teams=async()=> (await inspect()).events.filter(e=>e.kind==='team_round').map(e=>e.detail)
  const [first]=await teams()
  assert.equal(first.calls,5)
  assert.equal(first.organization.activated,false)
  assert.equal(first.organization.cross,false)
  assert.ok(!first.roster.some(m=>m.key==='复查'))
  assert.match(await cards.first().textContent(),/未触发交叉复核/)
  await assert.rejects(readFile(join(dir,'checks')),e=>e.code==='ENOENT')
  await post(page,'不同的历史材料不能外发')
  await cards.nth(1).waitFor()
  await post(page,'当前分歧',true)
  await cards.nth(2).waitFor()
  const third=(await teams())[2]
  assert.equal(third.calls,6)
  assert.deepEqual(third.voters,['甲','乙'])
  assert.equal(third.owner,'甲')
  assert.equal(third.reports[2].reserve,true)
  assert.equal(third.organization.cross,true)
  assert.equal(third.organization.reviewer,'second')
  const checks=await logs(dir,'checks')
  assert.equal(checks.length,1)
  assert.equal(checks[0].stage,'review')
  assert.equal(checks[0].sources.length,1)
  assert.doesNotMatch(JSON.stringify(checks),/不同的历史材料不能外发|previousNext|handoff/)
  const calls=await logs(dir,'calls')
  assert.deepEqual(calls.slice(-5).map(d=>d.stage),['plan','member','member','member','deliver'])
  assert.deepEqual(calls.at(-2).candidates,[{key:'甲'},{key:'乙'}])
  assert.equal(calls.at(-2).reports,undefined)
  assert.equal((await inspect()).events.filter(e=>e.kind==='team_reply').at(-1).actor,'second')
  await cards.nth(2).locator('summary').click()
  assert.match(await cards.nth(2).innerText(),/不参与本轮表决/)
  assert.match(await cards.nth(2).innerText(),/交叉复核 · 独立复核器/)
  await post(page,'继续分歧')
  await cards.nth(3).waitFor()
  assert.equal((await teams())[3].organization.cross,false)
  assert.equal((await logs(dir,'checks')).length,1)
  await post(page,'分歧，拒绝',true)
  await page.waitForSelector('.notice.failed')
  assert.equal((await teams()).length,4)
  assert.equal((await logs(dir,'checks')).length,2)
  assert.equal((await logs(dir,'calls')).at(-1).stage,'deliver')
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})

test('goal carries its explicit reviewer through pause, stops on review failure and identifies the failed service',opts,async t=>{
  const {page,client,action,dir}=await desktop(t,primary,secondary)
  await action('goal-new')
  await page.fill('#goalTarget','持续核对分歧')
  await page.selectOption('#goalProvider','fixture')
  await page.selectOption('#goalReviewer','second')
  await page.selectOption('#goalPeriod','1')
  assert.match(await page.locator('.goal-info').innerText(),/独立复核器/)
  await action('goal-create')
  await page.locator('.goal-result').first().waitFor()
  const id=itemId(page)
  const detail=()=>client.invoke({op:'detail',id})
  assert.equal((await detail()).goal.reviewer,'second')
  await action('goal-pause')
  await page.waitForSelector('[data-act="goal-resume"]')
  await action('goal-resume')
  assert.match(await page.locator('.goal-editor').innerText(),/按需使用 独立复核器/)
  await action('goal-confirm')
  await page.waitForSelector('.composer textarea')
  await page.fill('.composer textarea','认证失败')
  await page.click('.send')
  await page.waitForSelector('.notice.failed')
  const d=await detail()
  assert.equal(d.goal.state,'failed')
  assert.equal(d.goal.used,2)
  assert.equal((await logs(dir,'checks')).length,2)
  assert.equal(d.events.filter(e=>e.kind==='team_round').length,1)
  await client.invoke({op:'watch_check'})
  const w=await client.invoke({op:'watch'})
  assert.equal(w.cases[0].provider,'second')
  assert.equal(w.cases[0].state,'login')
  assert.ok((await client.invoke({op:'verify'})).ok)
})

test('unauthorized services, invalid reserve tasks and changed consent on a duplicate nonce are rejected',opts,async t=>{
  const {client,dir,page}=await desktop(t,primary,secondary)
  const request={op:'submit',nonce:'one',input:'同一输入',provider:'fixture',reviewer:'second',collaborate:true}
  await assert.rejects(client.invoke({...request,provider:'preview'}),/不可用/)
  for(const override of [{reviewer:'preview'},{reviewer:'fixture'},{reviewer:'missing'},{collaborate:false}]){
    await assert.rejects(client.invoke({...request,...override}),/交叉复核/)
  }
  const {id}=await client.invoke(request)
  assert.equal((await client.invoke(request)).id,id)
  await assert.rejects(client.invoke({...request,reviewer:null}),/编号/)
  await page.goto('http://mixwork.test/#item/'+id)
  await page.waitForSelector('.team-card')
  for(const input of ['越权','超限']){
    const before=(await logs(dir,'calls')).length
    const result=await client.invoke({...request,input,nonce:input})
    await page.goto('http://mixwork.test/#item/'+result.id)
    await page.waitForSelector('.notice.failed')
    assert.equal((await logs(dir,'calls')).length,before+1)
  }
  await assert.rejects(readFile(join(dir,'checks')),e=>e.code==='ENOENT')
  assert.equal((await client.invoke({op:'verify'})).ok,true)
})

test('local example shows a standby member joining only when evidence conflicts',opts,async t=>{
  const {page,client,errors}=await desktop(t)
  await page.selectOption('[data-model]','offline')
  const cards=page.locator('.team-card')
  for(const [i,input] of ['群里重复提醒，请复核签收记录。','改派后群里仍有重复提醒，签收记录前后矛盾。'].entries()){
    await page.fill('.composer textarea',input)
    await page.click('.team-toggle')
    assert.equal(await page.inputValue('#teamReviewer'),'')
    await page.click('.send')
    await cards.nth(i).waitFor()
  }
  const {events}=await client.invoke({op:'detail',id:itemId(page)})
  const [one,two]=events.filter(e=>e.kind==='team_round').map(e=>e.detail)
  assert.equal(one.organization.activated,false)
  assert.equal(two.organization.activated,true)
  assert.equal(two.reports[1].task.key,'反例复查')
  assert.deepEqual(two.voters,['打扰来源'])
  assert.equal(two.calls,5)
  assert.equal(two.roster[0].status,'retained')
  assert.equal(two.roster[1].status,'trial')
  await cards.last().locator('summary').click()
  assert.match(await cards.last().innerText(),/试用 → 长期跟进/)
  await cards.last().evaluate(el=>el.scrollIntoView({block:'start'}))
  if(process.env.MIXWORK_ORGANIZATION_SCREENSHOT)await page.screenshot({path:process.env.MIXWORK_ORGANIZATION_SCREENSHOT})
  await page.setViewportSize({width:390,height:840})
  assert.ok(await page.evaluate(()=>document.querySelector('#conversation').scrollWidth<=innerWidth))
  assert.deepEqual(errors,[])
})
