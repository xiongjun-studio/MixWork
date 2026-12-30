import {test} from 'node:test'
import assert from 'node:assert/strict'
import {join} from 'node:path'
import {writeFile} from 'node:fs/promises'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const opts={timeout:45000,skip:process.platform==='win32'}
async function setup(t,model,text){
  const {page,client,dir,errors}=await desktop(t,model)
  const file=join(dir,'list.txt')
  await writeFile(file,text)
  const {id}=await client.invoke({op:'goal_create',spec:{target:'跟进签收状态',criterion:'核对异常订单',provider:'fixture',
    source:'file',file,period:60,budget:10,hours:1,nonce:'recover'}})
  const state=()=>client.invoke({op:'channels',id})
  const inventory=async()=> (await client.invoke({op:'abilities',id})).scopes[0].teams[0]
  async function round(n,next){
    if(next){
      await writeFile(file,next)
      await client.invoke({op:'goal_note',id,version:(await state()).version,note:'只供汇总的补充说明 '+n})
    }
    for(let i=0;i<300;i++){
      const d=await client.invoke({op:'detail',id})
      if(d.goal.used>=n&&d.goal.state!=='running'){
        assert.equal(d.goal.state,'active',d.item.error||d.goal.reason)
        const team=d.events.findLast(e=>e.kind==='team_round').detail
        assert.equal(team.calls,4)
        assert.equal(d.events.filter(e=>e.kind==='team_step').length,n*4)
        return team
      }
      await wait(40)
    }
    assert.fail('未完成本轮')
  }
  return {id,page,client,round,errors,inventory,state}
}
const common=String.raw`
const d=JSON.parse(require('node:fs').readFileSync(0,'utf8').trim().split('\n').at(-1))
const assert=require('node:assert/strict')
const send=o=>console.log(JSON.stringify(o))
const key='核查'
const answer={title:'签收核对',summary:'待核实',body:'现有记录不足以确认签收，仍需原件。',question:'',options:[]}
const plan=(quote,need)=>send({issue:'核对记录',criterion:'识别待查项',reason:'独立核对',members:[
  {key,focus:'核对未签收记录',skill:'verify',tool:'source1'}],
  priority:{quote,why:'缺少原件',gap:'capability',need,method:'verify',verify:'对照回执和原始单号'}})
if(d.stage==='member'){
  assert.equal(d.records.length,1)
  for(const k of ['input','assignment','lineSource','referenceMatches','availableSkills','goal','gapMatches'])assert.equal(d[k],undefined)
  assert.doesNotMatch(JSON.stringify(d),/只供汇总|签字人|已派车/)
  send({quote:d.records[0].text.split('\n')[0],finding:'需要查原件',selectedLines:[1],dissent:'',next:'核查下一批',nominate:key})
}
const review={accept:true,priorityOk:true,useful:[1],reason:'独立核查有效',proofId:'P1',outcome:'wait',next:''}
`

test('授权来源之间按完整编号自动关联，独立成员不接触其他来源，复核筛掉不相关结果',opts,async t=>{
  const model=common+String.raw`
if(d.stage==='plan')plan('A-108 订单待查','缺少跨表比对能力')
if(d.stage==='deliver'){
  if(d.input.includes('签字人')){
    assert.equal(d.referenceMatches[0].quote,'A-108 签字人待确认')
    assert.equal(d.referenceMatches[0].head,undefined)
    assert.equal(d.referenceMatches[0].label,undefined)
  }else if(d.input.includes('已派车')){
    assert.equal(d.referenceMatches[0].quote,'A-108 已派车')
  }else assert.equal(d.referenceMatches,undefined)
  send(answer)
}
if(d.stage==='review'){
  const hit=d.gapMatches?.[0]
  if(hit)assert.equal(hit.via,'reference')
  send({...review,related:hit&&!d.input.includes('已派车')?[hit.id]:[]})
}
`
  const {page,id,client,round,state,errors,inventory}=await setup(t,model,'A-108 订单待查')
  await round(1)
  const c=await client.invoke({op:'channel_change',id,version:(await state()).version,
    change:{action:'add',kind:'inbox',label:'夜班记录',location:''}})
  const {key,revision}=c.channels[1]
  const deliver=(sequence,text)=>client.invoke({op:'channel_input',id,key,revision,input:{
    schema:'mixwork.input/v1',eventId:'e.'+sequence,sequence,operation:'snapshot',text}})
  const {receipt}=await deliver(1,'A-1080 已交\n\nA-108 签字人待确认')
  const team=await round(2)
  const [pair]=team.assessment.lookup.items
  assert.equal(pair.head,receipt)
  assert.deepEqual(pair.lines,[3])
  assert.equal(pair.term,'A-108')
  assert.equal((await inventory()).references,1)
  await page.evaluate(id=>{location.hash='item/'+id},id)
  await page.locator('.next-evidence .lookup-source').filter({hasText:'同编号 A-108'}).click()
  assert.match(await page.locator('.source-reader .marked').innerText(),/签字人/)
  await page.click('.abilities-link')
  await page.getByText(/已跨来源对照编号/).waitFor()
  await deliver(2,'A-108 已派车')
  assert.deepEqual((await round(3)).assessment.lookup.items,[])
  assert.equal((await inventory()).references,0)
  assert.deepEqual(errors,[])
})

const sheet=(n,except='已撤销')=>`A${n} 未签收\nB${n} 未签收 ${except}\nC${n} 已签收`
const learn=common+String.raw`
if(d.stage==='plan')plan(d.lineSource.rows[0],'需要筛选未签收的能力')
if(d.stage==='deliver'){
  assert.equal(!!d.reports[0].skillResult,d.round===4)
  send(answer)
}
if(d.stage==='review')send({...review,priorityOk:!d.input.includes('拒绝优先建议')})
`
test('无需模型提议即可从已复核的标注试学，盲测两轮后复用，反例撤回且不能原样恢复',opts,async t=>{
  const {page,client,id,round,inventory,errors}=await setup(t,learn,sheet(17))
  const first=await round(1)
  assert.equal(first.skillEvents[0].local,true)
  assert.deepEqual(first.skillEvents[0].rule,{all:['未签收'],except:['已撤销']})
  await page.evaluate(id=>{location.hash='item/'+id},id)
  await page.locator('.next-evidence .lookup-trial a').click()
  await page.getByText(/试用 0 \/ 2/).waitFor()
  for(const [n,action] of [[2,'tested'],[3,'activated'],[4,'used'],[5,'withdrawn']]){
    const team=await round(n,sheet(n+16,n===5?'已作废':'已撤销'))
    assert.equal(team.skillEvents[0].action,action)
    if(n<=3)assert.equal(team.assessment.lookup.trial.action,action)
    else assert.equal(team.assessment.lookup.trial,undefined)
    assert.equal(team.capabilities.used.includes('learned.L1'),n===4)
    assert.equal(team.capabilities.used.includes('tool.source1'),true)
    if(n===4)assert.deepEqual(team.assessment.lookup.items.find(x=>x.kind==='skill').lines,[1])
    if(n>=5)assert.deepEqual((await inventory()).skills,[])
  }
  assert.deepEqual((await round(6,sheet(22))).skillEvents,[])
  assert.ok((await client.invoke({op:'verify'})).ok)
  assert.deepEqual(errors,[])
})

test('没有独立确认的缺口不会试学，人工停用后不能原样重建',opts,async t=>{
  const {client,id,round,inventory}=await setup(t,learn,sheet(17)+'\n拒绝优先建议')
  const denied=await round(1)
  assert.equal(denied.assessment,undefined)
  assert.deepEqual(denied.skillEvents,[])
  await round(2,sheet(18))
  const {actor:provider,skills,revision}=await inventory()
  await client.invoke({op:'skill_stop',id,provider,revision,origin:skills[0].origin})
  assert.deepEqual((await round(3,sheet(19))).skillEvents,[])
  assert.deepEqual((await inventory()).skills,[])
})

test('外部访问申请只进入人工裁决，不附带试学、不新增授权',opts,async t=>{
  const request=common+String.raw`
if(d.stage==='plan')plan(d.lineSource.rows[0],'需要筛选未签收的能力')
if(d.stage==='deliver')send(answer)
if(d.stage==='review')send({...review,accessRequest:{need:'承运方系统',purpose:'核验签收图片'}})
`
  const {client,id,state,inventory}=await setup(t,request,sheet(17))
  for(let i=0;i<300;i++){
    const c=await state()
    if(c.state==='decision'){
      assert.equal(c.used,1)
      assert.deepEqual(c.channels.map(s=>s.kind),['file'])
      const {item,events}=await client.invoke({op:'detail',id})
      assert.match(item.question,/是否另行评估接入「承运方系统」/)
      const team=events.findLast(e=>e.kind==='team_round').detail
      assert.deepEqual(team.skillEvents.map(e=>e.action),['requested'])
      assert.equal(team.assessment.lookup.trial,undefined)
      assert.equal(team.calls,4)
      assert.deepEqual((await inventory()).skills,[])
      return
    }
    assert.notEqual(c.state,'failed')
    await wait(40)
  }
  assert.fail('未进入裁决')
})

test('字段核对独立试学，不受备注干扰，遇到重复字段整批撤回',opts,async t=>{
  const model=common.replace('核对未签收记录','核对状态为未签收的记录')+String.raw`
if(d.stage==='plan')plan(d.lineSource.rows[0],'精确筛选未签收记录')
if(d.stage==='deliver'){
  const r=d.reports[0]
  if(d.round===4)assert.deepEqual(r.skillResult.lines,[1])
  else assert.equal(r.skillResult,undefined)
  send(answer)
}
if(d.stage==='review')send(review)
`
  const batch=n=>'编号=A'+n+' 状态=未签收 备注=上次已签收\n编号=B'+n+' 状态：已签收 备注=曾未签收\n编号=C'+n+' 状态:未签收待核'
  const {page,id,round,inventory,errors}=await setup(t,model,batch(1))
  const [created]=(await round(1)).skillEvents
  assert.equal(created.local,true)
  assert.deepEqual(created.rule,{field:'状态',all:['未签收'],except:[]})
  await page.evaluate(id=>{location.hash='item/'+id},id)
  await page.locator('.team-card summary').first().click()
  assert.match(await page.locator('.skill-change .skill-rule').first().innerText(),/字段\s*状态\s*等于\s*未签收/)
  for(const [n,expected] of [[2,'tested'],[3,'activated'],[4,'used']]){
    const [event]=(await round(n,batch(n))).skillEvents
    assert.equal(event.action,expected)
    assert.deepEqual(event.test.actual,[1])
    assert.equal(event.test.used,n===4)
  }
  const [event]=(await round(5,batch(5)+' 状态=未签收')).skillEvents
  assert.equal(event.action,'withdrawn')
  assert.equal(event.test.unreadable,true)
  assert.deepEqual((await inventory()).skills,[])
  assert.deepEqual((await round(6,batch(6))).skillEvents,[])
  assert.deepEqual(errors,[])
})
