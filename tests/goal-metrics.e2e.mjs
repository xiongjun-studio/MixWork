import {test} from 'node:test'
import assert from 'node:assert/strict'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const fixture=String.raw`
const fs=require('node:fs')
const d=JSON.parse(fs.readFileSync(0,'utf8').trim().split('\n').at(-1))
const goal=d.goal
const send=o=>console.log(JSON.stringify(o))
if(goal==='中断')process.exit(1)
if(d.stage==='plan'){
  const ask=goal==='人工裁决'&&!d.decisions.length
  send({issue:d.round===1?'核对入库':'核对发货',criterion:'核对数量',members:[],reason:'直接分析',
    answer:{title:'本轮核对',summary:'仅有快照',body:'不应出现在汇总内的正文'+d.round,question:ask?'选择优先项？':'',options:ask?['覆盖','速度']:[]}})
}else if(d.stage==='review'){
  const loop=goal==='重复'
  const advance=loop||goal==='分步核对'&&d.round===1
  const repair=goal==='自动修正'&&!fs.existsSync(process.argv[2])
  if(repair)fs.writeFileSync(process.argv[2],'initial')
  send({accept:true,reason:repair?'长'.repeat(601):'核对已通过',useful:[],proofId:'P1',
    outcome:advance?'advance':goal==='人工停止'?'wait':'complete',next:loop?'核对入库。':advance?'核对发货':''})
}else throw Error('extra call')
`
test('local metrics distinguish review from human stops and link examples without running a check',
 {timeout:45000,skip:process.platform==='win32'},async t=>{
  const {client,page,errors}=await desktop(t,fixture)
  const ask=(op,args={})=>client.invoke({op,...args})
  const metrics=()=>ask('goal_metrics',{days:30})
  await assert.rejects(ask('goal_metrics',{days:0}))
  assert.equal((await metrics()).current.goals,0)
  await page.goto('http://mixwork.test/#watch')
  await page.locator('.goal-metrics').getByText(/还没有已结束/).waitFor()
  await page.goto('http://mixwork.test/')
  async function settled(id,n){
    for(let i=0;i<300;i++){
      const d=await ask('detail',{id})
      if(d.goal.used===n&&d.goal.state!=='running')return d.goal
      await wait(30)
    }
    throw Error('did not finish')
  }
  async function start(target,state){
    const {id}=await ask('goal_create',{spec:{target,source:'manual',file:'',criterion:'验收',period:60,hours:24,budget:5,provider:'fixture',nonce:target}})
    const g=await settled(id,1)
    assert.equal(g.state,state,target)
    return id
  }
  async function control(id,action){
    const version=(await ask('detail',{id})).goal.version
    await ask('goal_control',{id,action,version})
  }
  const steps=await start('分步核对','active')
  assert.equal((await metrics()).current.pending,1)
  await control(steps,'pause')
  await control(steps,'resume')
  assert.equal((await settled(steps,2)).state,'done')
  const choice=await start('人工裁决','decision')
  assert.equal((await metrics()).current.assisted,0)
  await ask('decide',{id:choice,answer:'覆盖'})
  assert.equal((await settled(choice,2)).state,'done')
  const stopped=await start('人工停止','active')
  await control(stopped,'stop')
  await start('中断','failed')
  await start('自动修正','done')
  await start('重复','active')
  const audit=await ask('verify')
  const data=await metrics()
  assert.deepEqual(data.current,{goals:6,completed:3,rounds:8,advanced:4,pending:0,waiting:1,decisions:1,
    interrupted:1,repeated:1,calls:16,interruptedCalls:1,repeatedCalls:2,assisted:1,repairs:1,repaired:1})
  assert.ok(!JSON.stringify(data).includes('不应出现在汇总内'))
  assert.equal(data.previous.goals,0)
  assert.deepEqual(data.autonomy.current,{independent:1,answers:1,notes:0,retries:0,reused:0})
  assert.equal(data.autonomy.previous.independent,0)
  assert.equal(data.examples.people[0].item,choice)
  assert.equal(data.examples.calls.length,2)
  await page.goto('http://mixwork.test/#watch')
  const panel=page.locator('.goal-metrics')
  const measure=key=>panel.locator('[data-key="'+key+'"]')
  assert.equal(await measure('goals').locator('b').innerText(),'50%')
  assert.equal(await measure('repairs').locator('b').innerText(),'100%')
  assert.equal(await measure('calls').locator('b').innerText(),'3 次')
  assert.equal(await measure('autonomy').locator('b').innerText(),'16.7%')
  await measure('autonomy').click()
  await panel.locator('.autonomy-compare').waitFor()
  assert.match(await panel.locator('.autonomy-compare').innerText(),/有效推进率\s+50%/)
  for(const width of [1300,850,390]){
    await page.setViewportSize({width,height:920})
    await panel.scrollIntoViewIfNeeded()
    assert.ok(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth))
    if(process.env.MIXWORK_AUTONOMY_SHOT){
      await page.waitForTimeout(320)
      await panel.screenshot({path:process.env.MIXWORK_AUTONOMY_SHOT+'/'+width+'.png'})
    }
  }
  await page.setViewportSize({width:1300,height:890})
  await measure('people').click()
  assert.match(await panel.locator('#measureDetail').innerText(),/提交裁决 1 次/)
  const periodPicker=await page.locator('#metricDays').elementHandle()
  await page.evaluate(()=>window.emitChange())
  await page.waitForTimeout(200)
  assert.ok(await periodPicker.evaluate(el=>el.isConnected))
  await measure('progress').click()
  assert.match(await panel.locator('#measureDetail').innerText(),/此前 30 天/)
  await page.selectOption('#metricDays','7')
  await panel.getByText(/此前 7 天/).waitFor()
  await measure('calls').click()
  assert.equal(await panel.locator('.measure-examples a').count(),2)
  for(const width of [1300,850,390]){
    await page.setViewportSize({width,height:880})
    await panel.scrollIntoViewIfNeeded()
    assert.ok(await page.locator('.watch-scroll').evaluate(e=>e.scrollWidth<=e.clientWidth))
    if(process.env.MIXWORK_METRICS_SHOT)await panel.screenshot({path:process.env.MIXWORK_METRICS_SHOT+'/'+width+'.png'})
  }
  const example=data.examples.calls[0]
  await panel.locator('.measure-examples a').first().click()
  await page.locator('#event-'+example.seq+'[open]').waitFor()
  await page.locator('.measure-return').click()
  await panel.locator('[data-key=calls][aria-expanded=true]').waitFor()
  assert.equal(await page.locator('#metricDays').inputValue(),'7')
  assert.equal((await ask('watch')).goal.enabled,false)
  assert.deepEqual(await ask('verify'),audit)
  assert.deepEqual(errors,[])
})
