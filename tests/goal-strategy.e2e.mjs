import {test} from 'node:test'
import assert from 'node:assert/strict'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const fixture=String.raw`
const fs=require('node:fs')
const prompt=fs.readFileSync(0,'utf8')
const d=JSON.parse(prompt.trim().split('\n').at(-1))
const send=o=>console.log(JSON.stringify(o))
const trial=prompt.includes('复核提交前自检格式')
const retry=prompt.includes('精简复核，只用一句话')
if(d.stage==='plan'){
  if(trial)throw Error('trial escaped review')
  send({issue:'核对收件单',criterion:'列出单号',members:[],reason:'核对原件',
    answer:{title:'本轮核对',summary:'已核对',body:'等待签收记录。',question:'',options:[]}})
}else if(d.stage==='review'){
  if(trial&&retry)throw Error('trial used for fallback')
  if(trial&&d.goal==='中断')process.exit(1)
  const bad=!retry&&(!trial||d.assignment.note==='单号 6'||d.goal==='无改善')
  send({accept:true,reason:bad?'长'.repeat(601):'已注明缺少签收记录',useful:[],proofId:'P1',outcome:'wait',next:''})
}else throw Error('unexpected call')
`
const opts={timeout:45000,skip:process.platform==='win32'}
async function goal(client,target){
  const {id}=await client.invoke({op:'goal_create',spec:{target,criterion:'核对单号',provider:'fixture',file:'',
    source:'manual',period:60,budget:10,hours:24,nonce:target}})
  let version
  return {id,async round(n,state='active'){
    if(n>1)await client.invoke({op:'goal_note',id,version,note:'单号 '+n})
    for(let i=0;i<300;i++){
      const d=await client.invoke({op:'detail',id})
      if(d.goal.used===n&&d.goal.state!=='running'){
        assert.equal(d.goal.state,state,d.item.error)
        version=d.goal.version
        const outcome=d.events.findLast(e=>e.kind==='goal_outcome')
        const events=d.events.filter(e=>e.run===outcome.run)
        return {action:outcome.detail.adaptation?.action,calls:events.filter(e=>e.kind==='team_step').length,
          trial:events.some(e=>e.kind==='review_trial')}
      }
      await wait(30)
    }
    throw Error('goal timeout')
  }}
}

test('format corrections lead to two verified trials, retention, rollback and cooldown',opts,async t=>{
  const {client,page,action,errors}=await desktop(t,fixture)
  const g=await goal(client,'核对入库')
  const expected=[undefined,undefined,'observe','retain','keep','rollback',undefined,undefined,undefined]
  for(const [i,action] of expected.entries()){
    const calls=['observe','retain','keep'].includes(action)?2:3
    assert.deepEqual(await g.round(i+1),{action,calls,trial:!!action},'round '+(i+1))
  }
  const report=await client.invoke({op:'goal_metrics',days:30})
  assert.deepEqual(report.adjustments,{trials:2,retained:1,discarded:0,rolled_back:1})
  assert.equal(report.current.calls,24)
  assert.equal(report.current.repaired,6)
  assert.equal(report.current.advanced,0)
  await page.setViewportSize({width:390,height:840})
  await page.goto('http://mixwork.test/#item/'+g.id)
  await page.locator('.goal-result').filter({hasText:'已恢复原复核提示'}).waitFor()
  await action('goal-plan')
  const plan=page.locator('#goalPlan')
  await plan.locator('summary').filter({hasText:'第 4 轮'}).click()
  assert.match(await plan.innerText(),/已保留精简复核提示/)
  assert.match(await plan.innerText(),/每轮调用 3 次。本轮调用 2 次/)
  assert.ok(await plan.evaluate(e=>e.scrollWidth<=e.clientWidth))
  await page.keyboard.press('Escape')
  await page.goto('http://mixwork.test/#watch')
  await page.locator('.goal-metrics [data-key="repairs"]').click()
  assert.match(await page.locator('#measureDetail').innerText(),/试用精简复核提示 2 轮，保留 1 次，停止试用 0 次，恢复原提示 1 次/)
  assert.deepEqual(errors,[])
})

test('unhelpful or interrupted review trial is discarded and never counted as retained',opts,async t=>{
  const {client}=await desktop(t,fixture)
  for(const target of ['无改善','中断']){
    const g=await goal(client,target)
    for(const n of [1,2])assert.equal((await g.round(n)).trial,false)
    const interrupted=target==='中断'
    assert.deepEqual(await g.round(3,interrupted?'failed':'active'),{action:'discard',calls:interrupted?2:3,trial:true})
    if(!interrupted)assert.equal((await g.round(4)).trial,false)
  }
  const report=await client.invoke({op:'goal_metrics',days:7})
  assert.deepEqual(report.adjustments,{trials:2,retained:0,discarded:2,rolled_back:0})
  assert.equal(report.current.interrupted,1)
})
