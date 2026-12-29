import {test} from 'node:test'
import assert from 'node:assert/strict'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const model=String.raw`
const d=JSON.parse(require('node:fs').readFileSync(0,'utf8').trim().split('\n').at(-1))
const assert=require('node:assert/strict')
const received=d.input.includes('R-112')
const invalid=['自带路径','未知类型'].includes(d.goal)
if(d.stage==='plan'){
  const {cli,channel,tool,method}=d.capabilities
  assert.deepEqual(cli.map(x=>x.id),['primary'])
  assert.deepEqual(tool.map(x=>x.id),d.available)
  assert.ok(method.some(x=>x.id==='verify'))
  assert.ok(!JSON.stringify(d.capabilities).includes('fixture'))
  for(const c of channel)assert.deepEqual(Object.keys(c).sort(),['id','label','state'])
  const sourceRequest={kind:'inbox',need:'承运方签收单号',purpose:'核实这笔订单是否已签收'}
  if(d.goal==='手动选择')sourceRequest.kind='file'
  if(d.goal==='自带路径')sourceRequest.path='/untrusted'
  if(d.goal==='未知类型')sourceRequest.kind='remote'
  const body=received?'签收单号为 R-112，已核对。':'尚未收到签收单号。'
  console.log(JSON.stringify({issue:'核对回执',criterion:'提供签收单号',reason:'直接核对',members:[],
    sourceRequest,answer:{title:'签收记录',summary:body,body,question:'',options:[]}}))
}else if(d.stage==='review'){
  assert.equal(d.capabilities,undefined)
  assert.equal(d.sourceStatus?.id,d.sourceRequest?.kind)
  if(invalid)assert.equal(d.sourceStatus,undefined)
  else assert.deepEqual(Object.keys(d.sourceStatus).sort(),['id','label','state'])
  assert.equal(d.sourceRequest?.kind,invalid?undefined:d.goal==='手动选择'?'file':'inbox')
  console.log(JSON.stringify({accept:true,reason:'已核查',useful:[],proofId:'P1',
    outcome:received?'complete':'wait',next:received?'':'等待回执',sourceOk:d.goal==='未复核'?undefined:true}))
}else throw Error('unexpected call')
`
async function create(client,target){
  const {id}=await client.invoke({op:'goal_create',spec:{target,criterion:'核对凭证',source:'manual',file:'',
    provider:'fixture',period:60,hours:24,budget:5,nonce:target}})
  return id
}
async function settled(client,id,round){
  for(let i=0;i<250;i++){
    const d=await client.invoke({op:'detail',id})
    if(d.goal.used===round&&d.goal.state!=='running'){
      assert.notEqual(d.goal.state,'failed',d.goal.reason)
      assert.equal(d.events.filter(e=>e.kind==='team_step').length,2*round)
      return {goal:d.goal,team:d.events.findLast(e=>e.kind==='team_round').detail,events:d.events}
    }
    await wait(40)
  }
  throw Error('goal timeout')
}
const opts={timeout:40000,skip:process.platform==='win32'}
test('a reviewed suggestion opens existing channel controls, then reuses the inbox and wakes on new evidence',opts,async t=>{
  const {client,page,action,errors}=await desktop(t,model)
  const id=await create(client,'核对订单签收情况')
  const channels=()=>client.invoke({op:'channels',id})
  const first=await settled(client,id,1)
  assert.equal(first.team.sourceRequest.kind,'inbox')
  assert.equal(first.team.capabilities.available.channel.find(c=>c.id==='inbox').state,'not_connected')
  assert.deepEqual(first.team.capabilities.used,['cli.primary'])
  assert.equal((await channels()).channels.length,0)
  await page.setViewportSize({width:390,height:800})
  await page.goto('http://mixwork.test/#item/'+id)
  const card=page.locator('.next-evidence')
  assert.match(await card.innerText(),/添加接收渠道/)
  assert.equal(await card.evaluate(el=>el.scrollWidth<=el.clientWidth),true)
  if(process.env.MIXWORK_CAP_SHOT)await page.screenshot({path:process.env.MIXWORK_CAP_SHOT+'/receipt.png'})
  await action('goal-supply')
  assert.ok(await page.locator('[data-form=goalNote] textarea').evaluate(el=>el===document.activeElement))
  await action('goal-connect')
  assert.equal(await page.locator('#channelKind').inputValue(),'inbox')
  assert.equal(await page.locator('#goalFile').inputValue(),'')
  await page.keyboard.press('Escape')
  assert.equal((await channels()).channels.length,0)
  await action('goal-connect')
  await page.locator('[data-channel=save]').click()
  assert.equal(await page.locator('#channelText').inputValue(),'')
  assert.equal(await page.locator('.channel-identity').isVisible(),false)
  await page.locator('.channel-example summary').click()
  assert.ok(await page.locator('.channel-identity').isVisible())
  await page.keyboard.press('Escape')
  await card.waitFor({state:'detached'})
  const a=await channels()
  assert.equal(a.channels.length,1)
  assert.equal(a.used,1)
  await client.invoke({op:'goal_note',id,version:a.version,note:'已安排投递，请检查。'})
  const second=await settled(client,id,2)
  assert.equal(second.team.capabilities.available.channel.find(c=>c.id==='inbox').state,'waiting')
  assert.match(await card.innerText(),/向已有渠道投递/)
  await action('goal-connect')
  await page.locator('#channelText').fill('订单签收单号 R-112')
  await page.locator('[data-channel=save]').click()
  const last=await settled(client,id,3)
  assert.equal(last.goal.state,'done')
  assert.equal(last.team.sourceRequest,undefined)
  assert.equal((await channels()).channels.length,1)
  assert.ok((await client.invoke({op:'verify'})).ok)
  assert.deepEqual(errors,[])
})

test('invalid scope or missing review withholds the shortcut without discarding the answer',opts,async t=>{
  const {client}=await desktop(t,model)
  for(const name of ['自带路径','未知类型','未复核']){
    const id=await create(client,name)
    const {team,events,goal}=await settled(client,id,1)
    assert.equal(goal.state,'active')
    assert.equal(team.sourceRequest,undefined)
    assert.ok(events.some(e=>e.kind==='source_skipped'))
    assert.equal((await client.invoke({op:'channels',id})).channels.length,0)
  }
})

test('a stale file form cannot change scope and a paused inbox stays paused',opts,async t=>{
  const {client,page,action,errors}=await desktop(t,model)
  const file=await create(client,'手动选择')
  const first=await settled(client,file,1)
  await page.goto('http://mixwork.test/#item/'+file)
  await action('goal-connect')
  assert.equal(await page.locator('#channelKind').inputValue(),'file')
  assert.equal(await page.locator('#goalFile').inputValue(),'')
  const change={action:'add',kind:'inbox',label:'接收签收单',location:''}
  await client.invoke({op:'channel_change',id:file,version:first.goal.version,change})
  await page.locator('[data-channel=save]:disabled').waitFor()
  await page.keyboard.press('Escape')
  await page.locator('.next-evidence').waitFor({state:'detached'})
  assert.deepEqual((await client.invoke({op:'channels',id:file})).channels.map(c=>c.kind),['inbox'])

  const id=await create(client,'暂停接收')
  const {goal}=await settled(client,id,1)
  const added=await client.invoke({op:'channel_change',id,version:goal.version,change})
  const {key}=added.channels[0]
  const paused=await client.invoke({op:'channel_change',id,version:added.version,change:{action:'pause',key}})
  await client.invoke({op:'goal_note',id,version:paused.version,note:'当前只有摘要。'})
  const {team}=await settled(client,id,2)
  assert.equal(team.capabilities.available.channel.find(c=>c.id==='inbox').state,'paused')
  await page.goto('http://mixwork.test/#item/'+id)
  assert.match(await page.locator('.next-evidence').innerText(),/管理已暂停渠道/)
  await action('goal-connect')
  await page.locator('[data-channel=resume]').waitFor()
  assert.equal(await page.locator('#channelText,#channelKind').count(),0)
  assert.equal((await client.invoke({op:'channels',id})).channels[0].enabled,false)
  assert.deepEqual(errors,[])
})
