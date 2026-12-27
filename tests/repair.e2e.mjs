import {test} from 'node:test'
import assert from 'node:assert/strict'
import {join} from 'node:path'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const opts={timeout:50000,skip:process.platform==='win32'}
const model=String.raw`
const fs=require('node:fs')
const assert=require('node:assert/strict')
const prompt=fs.readFileSync(0,'utf8')
const d=JSON.parse(prompt.trim().split('\n').at(-1))
const name=d.goal||d.task?.focus
const log=process.argv[2]
const previous=fs.existsSync(log)?fs.readFileSync(log,'utf8').trim().split('\n').map(JSON.parse):[]
const again=previous.some(x=>x.goal===name&&x.stage===d.stage)
fs.appendFileSync(log,JSON.stringify(d)+'\n')
const reply=v=>console.log(JSON.stringify(v))
const draft='第 5、6 行都是空行。\n凭证已经确认。'
const fixed='第 5 行为空行，第 6 行是归档索引。第 7 行列出了凭证保管位置，实际交运时间仍待核实。'
const answer=body=>({title:'核对交运记录',summary:'核对原始凭证',body,question:'',options:[]})
const evidence=name==='证据不足'||name==='越过证据'
if(d.stage==='plan'){
  const n=name==='预算不足'?2:name==='已满'?3:['交叉','核对交运行号','重做汇总','重新复核','外部失败','错误文本'].includes(name)?1:0
  const members=Array.from({length:n},(_,i)=>({key:['交运核对','签收核对','时间核对'][i],focus:name+(i||''),tool:'input',skill:'verify'}))
  reply({reason:'按原始交运记录核对',issue:'核对时间和凭证',criterion:'区分交运记录与签收原件，标出尚未核实的时间。',members,answer:n?null:answer(draft),
    priority:{quote:'仓库已交给承运人',why:'记录中的交运时间缺少承运人签收凭证佐证。',gap:'evidence',need:'承运人签收凭证',method:'verify',verify:'取得签收原件后，对照交运记录核实实际时间。'}})
}else if(d.stage==='member'){
  reply({quote:'仓库已交给承运人',finding:'应核对交运时间',nominate:'交运核对',next:'',needsCheck:name==='交叉',dissent:name==='交叉'?'时间不明':''})
}else if(d.stage==='deliver'){
  if(name==='外部失败'){console.error('unauthorized 401');process.exit(1)}
  else if(name==='错误文本')console.log('no service')
  else if(name==='重做汇总'&&!again)console.log('{"body":"截断')
  else reply(answer(['重做汇总','重新复核'].includes(name)?fixed:draft))
}else if(d.stage==='revise'){
  assert.equal(d.draft.body,draft)
  assert.equal(d.proofOptions,undefined)
  assert.equal(d.reports[0]?.memberId,undefined)
  assert.deepEqual(d.blankLines,[5])
  assert.equal(d.lineSource.rows[5],'归档索引')
  assert.equal(d.feedback.kind,evidence?'evidence':'citation')
  if(name==='等待暂停')setTimeout(()=>{},20000)
  else if(name==='新裁决')reply({...answer(fixed),question:'是否授权？',options:['授权','拒绝']})
  else reply(answer(name==='未修改'?draft:fixed))
}else if(d.stage==='review'){
  assert.deepEqual(d.blankLines,[5])
  assert.equal(d.feedback,undefined)
  assert.equal(d.draft,undefined)
  const corrected=d.candidate.body===fixed
  if(corrected)assert.deepEqual(d.proofOptions,{P1:fixed})
  const accept=corrected&&name!=='再次拒绝'
  const verdict={accept,reason:accept?'已对照原文，仍待凭证':evidence?'现有索引无法确认原件。':'第 6 行为归档索引，只有第 5 行为空。',next:'',
    outcome:name==='越过证据'&&corrected?'complete':'wait',useful:name==='重新复核'&&!again?['错名']:d.reports.map(x=>x.memberId),
    proofId:corrected&&name==='旧凭据'?'P2':'P1',priorityOk:accept,related:accept?[1]:[]}
  if(!accept&&name!=='一般拒绝')verdict.repairKind=evidence?'evidence':'citation'
  if(name==='任意文本')verdict.repairKind='第 5 行为空，直接改成这一句。'
  if(name==='权限请求')verdict.accessRequest={need:'邮件',purpose:'取原件'}
  if(name==='复核越权'&&corrected)verdict.accessRequest={need:'邮件',purpose:'取原件'}
  reply(verdict)
}else throw Error('unexpected stage')
`
const file=join(process.cwd(),'examples/发货补证示例.txt')
async function start(client,target){
  return (await client.invoke({op:'goal_create',spec:{target,criterion:'核对凭证',source:'file',file,
    provider:'fixture',reviewer:target==='交叉'?'second':null,period:60,hours:1,budget:3,nonce:target}})).id
}
async function until(client,id,ready){
  for(let i=0;i<350;i++){
    const doc=await client.invoke({op:'detail',id})
    if(ready(doc))return doc
    await wait(35)
  }
  throw Error('goal timeout')
}
async function run(client,target,success,stages){
  const id=await start(client,target)
  const doc=await until(client,id,x=>x.events.some(e=>['goal_outcome','failed'].includes(e.kind)))
  const rows=kind=>doc.events.filter(e=>e.kind===kind)
  assert.equal(doc.goal.state,success?'active':'failed',target+' '+doc.item.error)
  assert.equal(doc.goal.used,1)
  const steps=await Promise.all(rows('team_step').map(({seq})=>client.invoke({op:'event',id,seq})))
  assert.deepEqual(steps.map(x=>x.stage),stages.split(' '),target)
  assert.equal(rows('team_round').length,+success)
  assert.equal(rows('result').length,+success)
  assert.equal(rows('repair_done').length,+success)
  assert.ok(rows('repair_start').length<=1)
  if(!success)assert.equal((await client.invoke({op:'artifacts',id})).files.length,0)
  assert.ok((await client.invoke({op:'verify'})).ok)
  return {id,team:rows('team_round')[0]?.detail,steps,rows,doc}
}

test('a corrected citation is independently reviewed and archived once within the same six calls',opts,async t=>{
  const {client,page,action,errors}=await desktop(t,model)
  await action('goal-new')
  await page.selectOption('#goalProvider','fixture')
  assert.match(await page.locator('.goal-info').innerText(),/自动修正和复核计入每轮 6 次/)
  await page.keyboard.press('Escape')
  const {team,id,rows}=await run(client,'核对交运行号',true,'plan member deliver review revise review')
  assert.equal(team.calls,6)
  assert.equal(team.repair.kind,'citation')
  assert.equal(team.repair.extraCalls,2)
  assert.equal(team.assessment.lookup.items[0].lines[0],7)
  assert.equal(team.check.proof,rows('result')[0].detail.body)
  assert.equal(rows('team_owner').length,1)
  assert.equal(rows('team_plan').length,1)
  const {files}=await client.invoke({op:'artifacts',id})
  const read=async kind=>(await client.invoke({op:'artifact_read',id,key:files.find(f=>f.kind===kind).key,version:1})).body
  assert.deepEqual(JSON.parse(await read('process')).repair,team.repair)
  assert.doesNotMatch(await read('answer'),/凭证已经确认/)
  await page.evaluate(id=>{location.hash='item/'+id},id)
  await page.locator('.repair-badge').waitFor()
  await page.locator('.team-card summary').click()
  const note=page.locator('.team-repair')
  assert.match(await note.innerText(),/第 6 行为归档索引/)
  assert.match(await note.innerText(),/6 次.*2 次/)
  for(const width of [1320,390]){
    await page.setViewportSize({width,height:width===390?812:916})
    await note.evaluate(el=>el.scrollIntoView({block:'center'}))
    assert.ok(await page.evaluate(()=>document.querySelector('#page').scrollWidth<=innerWidth))
    if(process.env.MIXWORK_REPAIR_SHOTS)await page.screenshot({path:join(process.env.MIXWORK_REPAIR_SHOTS,'repair-'+width+'.png')})
  }
  assert.deepEqual(errors,[])
})

test('only the faulty stage repeats, reusing existing sources without more members',opts,async t=>{
  const {client}=await desktop(t,model)
  for(const [name,stages,kind,extra] of [
    ['证据不足','plan review revise review','evidence',2],
    ['重做汇总','plan member deliver deliver review','format',1],
    ['重新复核','plan member deliver review review','review_format',1]
  ]){
    const {team,steps}=await run(client,name,true,stages)
    assert.equal(team.repair.kind,kind)
    assert.equal(team.repair.extraCalls,extra)
    assert.equal(team.calls,steps.length)
    assert.equal(team.check.outcome,'wait')
  }
})

test('rejection, insufficient budget, cross review and CLI errors are never retried by switching services',opts,async t=>{
  const {client}=await desktop(t,model,model)
  for(const [name,stages] of [
    ['一般拒绝','plan review'],['任意文本','plan review'],['权限请求','plan review'],['预算不足','plan member member deliver review'],
    ['已满','plan member member member deliver review'],['交叉','plan member deliver review'],
    ['外部失败','plan member deliver'],['错误文本','plan member deliver']
  ]){
    const {steps,rows}=await run(client,name,false,stages)
    assert.equal(rows('repair_start').length,0)
    if(name==='交叉')assert.equal(steps.at(-1).provider,'second')
  }
})

test('changed permission, stale proof or a second rejection cannot publish a repaired answer',opts,async t=>{
  const {client}=await desktop(t,model)
  for(const name of ['未修改','新裁决','再次拒绝','旧凭据','越过证据','复核越权']){
    await run(client,name,false,['未修改','新裁决'].includes(name)?'plan review revise':'plan review revise review')
  }
})

test('pausing during revision prevents the final review and leaves the goal paused',opts,async t=>{
  const {client}=await desktop(t,model)
  const id=await start(client,'等待暂停')
  const doc=await until(client,id,x=>x.events.filter(e=>e.kind==='team_step').length===3)
  await client.invoke({op:'goal_control',id,version:doc.goal.version,action:'pause'})
  const end=await until(client,id,x=>x.events.some(e=>e.kind==='cancelled'))
  assert.equal(end.goal.state,'paused')
  assert.equal(end.events.filter(e=>e.kind==='team_step').length,3)
  assert.ok(!end.events.some(e=>['team_round','repair_done','result'].includes(e.kind)))
})
