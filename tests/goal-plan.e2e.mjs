import {test} from 'node:test'
import assert from 'node:assert/strict'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const model=String.raw`
const d=JSON.parse(require('node:fs').readFileSync(0,'utf8').trim().split('\n').at(-1))
const steps=[{task:'计算账面结余',criterion:'按品种列出计算过程'},{task:'核对盘点差额',criterion:'列出短缺数量及方向'}]
if(d.goal==='重复计划')steps.push({...steps[0],task:'计算 账面结余'})
if(d.goal==='越权字段')steps[0].command='forbidden'
if(d.stage==='plan'){
 const row={issue:'核对入库记录',criterion:'列出两个品种',reason:'逐项计算',members:[],
   answer:{title:'核对',summary:'核对库存',body:'入库共 30 件。',question:'',options:[]}}
 if(d.round===1)row.steps=steps
 else{
   if(d.currentStep?.task!==steps[0].task||d.previousSteps?.length!==1)throw Error('lost plan')
   row.answer.body='账面结余为 A 7 件，B 16 件。'
   row.issue=d.currentStep.task
   row.criterion=d.currentStep.criterion
   if(d.goal==='丢弃待办')row.steps=[]
 }
 console.log(JSON.stringify(row))
}else if(d.stage==='review'){
 console.log(JSON.stringify({accept:true,useful:[],reason:'已核查',proofId:'P1',
   outcome:d.goal==='提前完成'?'complete':'advance',next:d.goal==='跳步'?'S2':'S1'}))
}else throw Error('unexpected operation')
`
async function create(client,target){
  const {id}=await client.invoke({op:'goal_create',spec:{target,criterion:'核对账面与实盘',source:'workspace',file:'',
    provider:'fixture',period:60,hours:24,budget:3,nonce:target}})
  return id
}
async function settled(client,id,round){
  for(let i=0;i<200;i++){
    const d=await client.invoke({op:'detail',id})
    if(d.goal.used===round&&d.goal.state!=='running')return d
    await wait(40)
  }
  throw Error('goal timeout')
}
const opts={timeout:40000,skip:process.platform==='win32'}
test('the goal keeps a compact plan and its review history after reopening',opts,async t=>{
  const {client,page,action,errors}=await desktop(t,model)
  const id=await create(client,'核对库存')
  const d=await settled(client,id,1)
  assert.equal(d.goal.task,'计算账面结余')
  await page.goto('http://mixwork.test/#item/'+id)
  await action('goal-plan')
  const plan=page.locator('#goalPlan')
  assert.equal(await plan.locator('li').count(),2)
  assert.match(await plan.innerText(),/按品种列出计算过程/)
  assert.match(await plan.innerText(),/入库共 30 件/)
  if(process.env.MIXWORK_PLAN_SHOT)await page.screenshot({path:process.env.MIXWORK_PLAN_SHOT+'/plan.png'})
  await page.keyboard.press('Escape')
  await action('goal-pause')
  await action('goal-resume')
  await action('goal-confirm')
  assert.equal((await settled(client,id,2)).goal.task,'核对盘点差额')
  await page.setViewportSize({width:390,height:800})
  await page.reload()
  await action('goal-plan')
  assert.equal(await plan.locator('li').count(),1)
  assert.equal(await plan.locator('details').count(),2)
  assert.match(await plan.innerText(),/下一步 · 核对盘点差额/)
  assert.match(await plan.innerText(),/账面结余为 A 7 件，B 16 件/)
  assert.equal(await plan.evaluate(el=>el.scrollWidth<=el.clientWidth),true)
  if(process.env.MIXWORK_PLAN_SHOT)await page.screenshot({path:process.env.MIXWORK_PLAN_SHOT+'/phone.png'})
  assert.deepEqual(errors,[])
})
test('unreviewed plans cannot skip, overwrite or complete work',opts,async t=>{
  const {client}=await desktop(t,model)
  for(const target of ['提前完成','重复计划','越权字段','跳步','丢弃待办']){
    const id=await create(client,target)
    let doc=await settled(client,id,1)
    if(target==='丢弃待办'){
      assert.equal(doc.goal.task,'计算账面结余')
      for(const action of ['pause','resume']){
        await client.invoke({op:'goal_control',id,action,version:doc.goal.version})
        doc=await client.invoke({op:'detail',id})
      }
      doc=await settled(client,id,2)
    }
    assert.equal(doc.goal.state,'failed',target)
    const rounds=doc.events.filter(e=>e.kind==='team_round')
    assert.equal(rounds.length,+(target==='丢弃待办'))
    if(rounds.length)assert.equal(rounds[0].detail.roadmap.pending.length,2)
  }
  assert.equal((await client.invoke({op:'verify'})).ok,true)
})
