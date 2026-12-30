import {test} from 'node:test'
import assert from 'node:assert/strict'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const options={skip:process.platform==='win32',timeout:45000}
const fixture=String.raw`
const assert=require('node:assert/strict')
const d=JSON.parse(require('node:fs').readFileSync(0,'utf8').trim().split('\n').at(-1))
const send=value=>console.log(JSON.stringify(value))
assert.ok(!('access_choices' in d||'accessChoices' in d))
if(d.stage==='plan'){
  if(d.input.includes('第三批'))assert.equal(d.decisions.length,0)
  const business=d.input.includes('另有业务问题')
  send({members:[],issue:'核对回执',criterion:'确认签收人',reason:'查看记录',answer:{
    title:'核对',summary:'等待原件',body:'目前还需要签收原件。',question:business?'决定优先处理哪组？':'',options:business?['甲','乙']:[]}})
}else if(d.stage==='review'){
  const purpose=d.input.includes('用途变化')?'检查送达时间':'核实签收人'
  send({accept:true,useful:[],proofId:'P1',outcome:'wait',reason:'继续等材料',next:'',
    accessRequest:{need:'承运系统',purpose}})
}else throw Error('unexpected call')
`
async function open(t,budget=10){
  const {client,page,errors}=await desktop(t,fixture)
  const {id}=await client.invoke({op:'goal_create',spec:{target:'持续关注签收记录',criterion:'核对回执',provider:'fixture',
    source:'manual',file:'',period:60,budget,hours:24,nonce:'check'}})
  const ask=(op,params={})=>client.invoke({op,id,...params})
  const current=()=>ask('channels')
  async function settled(used,state){
    for(let step=0;step<300;step++){
      const doc=await ask('detail')
      if(doc.goal.used===used&&doc.goal.state!=='running'){
        assert.equal(doc.goal.state,state,doc.item.error||doc.goal.reason)
        assert.equal(doc.events.filter(e=>e.kind==='team_step').length,used*2)
        return doc
      }
      await wait(30)
    }
    assert.fail('目标未结束本轮')
  }
  const decide=answer=>ask('decide',{answer})
  const note=async note=>ask('goal_note',{version:(await current()).version,note})
  return {client,page,errors,id,ask,current,settled,decide,note}
}

test('新批次按原裁决等待，授权范围、用途和业务问题变化后不能沿用',options,async t=>{
  const {page,errors,id,client,ask,current,settled,decide}=await open(t)
  await settled(1,'decision')
  await decide('登记需求，另行评估')
  const initial=await settled(2,'active')
  const first=initial.events.findLast(e=>e.kind==='decision')
  assert.equal(initial.events.at(-1).detail.reusedDecision,first.seq)
  const cfg=await ask('channel_change',{version:(await current()).version,change:{action:'add',kind:'inbox',label:'签收记录',location:''}})
  const [{key,revision}]=cfg.channels
  const send=(sequence,text)=>ask('channel_input',{key,revision,input:{
    schema:'mixwork.input/v1',eventId:'sample.'+sequence,sequence,operation:'snapshot',text}})
  await send(1,'第二批')
  await settled(3,'decision')
  await decide('维持当前范围')
  const doc=await settled(4,'active')
  const prior=doc.events.findLast(e=>e.kind==='decision')
  await send(2,'第三批')
  const next=await settled(5,'active')
  const reuse=next.events.findLast(e=>e.kind==='goal_outcome').detail
  assert.equal(reuse.reusedDecision,prior.seq)
  assert.equal(reuse.review.outcome,'wait')
  assert.equal(next.item.question,'')
  assert.equal((await current()).channels.length,1)
  const audit=await client.invoke({op:'verify'})
  await page.evaluate(id=>{location.hash='item/'+id},id)
  await page.locator('.reuse-decision').last().click()
  await page.locator('#event-'+prior.seq+'[open]').waitFor()
  await page.goto('http://mixwork.test/#watch')
  await page.click('.measure-list [data-key=autonomy]')
  assert.match(await page.innerText('.autonomy-compare'),/沿用接入裁决\s+3 次/)
  assert.deepEqual(await client.invoke({op:'verify'}),audit)
  await send(3,'第四批 用途变化')
  const changed=await settled(6,'decision')
  assert.match(changed.item.question,/检查送达时间/)
  await decide('维持当前范围')
  await settled(7,'active')
  await send(4,'第五批 另有业务问题')
  assert.match((await settled(8,'decision')).item.question,/决定优先/)
  const report=await client.invoke({op:'goal_metrics',days:7})
  assert.equal(report.current.assisted,1)
  assert.equal(report.current.decisions,4)
  assert.deepEqual(report.autonomy.current,{independent:0,answers:3,notes:0,retries:0,reused:4})
  assert.deepEqual(errors,[])
})

test('自定义条件不能替用户解释，重新授权后旧选择失效',options,async t=>{
  const {ask,current,settled,decide,errors}=await open(t,3)
  await settled(1,'decision')
  await decide('仅对此批维持当前范围，下一批重新确认')
  await settled(2,'decision')
  await decide('维持当前范围')
  await settled(3,'spent')
  await ask('goal_control',{action:'renew',version:(await current()).version})
  // A new epoch resets the round budget. New material wakes the goal.
  for(let i=0;i<150;i++){
    const c=await current()
    if(c.state==='decision')break
    if(c.state==='active'&&c.used===0)await ask('goal_note',{note:'新一批',version:c.version})
    await wait(40)
  }
  assert.equal((await current()).state,'decision')
  assert.deepEqual(errors,[])
})
