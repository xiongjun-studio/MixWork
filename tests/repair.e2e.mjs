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
  const {team,id,rows,steps}=await run(client,'核对交运行号',true,'plan member deliver review revise review')
  for(const {stage,prompt} of steps){
    if(stage==='member')continue
    assert.match(prompt,/用户原始验收条件 assignment\.criterion/)
    assert.equal(JSON.parse(prompt.split('\n').at(-1)).assignment.criterion,'核对凭证')
  }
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

const earlyErrors=String.raw`
const fs=require('node:fs')
const assert=require('node:assert/strict')
const prompt=fs.readFileSync(0,'utf8')
const d=JSON.parse(prompt.trim().split('\n').at(-1))
const name=d.goal||d.task?.focus||d.finding
const log=process.argv[2]
const past=fs.existsSync(log)?fs.readFileSync(log,'utf8').split('\n'):[]
const repeat=past.includes(name)
fs.appendFileSync(log,name+'\n')
const send=x=>console.log(JSON.stringify(x))
const answer={title:'记录',summary:'需核实',body:'原件未附，待核实。',question:'',options:[]}
if(d.stage==='plan'){
  if(name==='服务故障'){console.error('unauthorized 401');process.exit(1)}
  if(name==='无效文本'){console.log('service unavailable');process.exit()}
  if(name==='再次截断'||(name.startsWith('截断')&&!repeat)){
    console.log('{"issue":"不可信的初稿内容')
    process.exit()
  }
  assert.ok(!prompt.includes('不可信的初稿内容'))
  const count=['引文超额','截断超额'].includes(name)?3:name.startsWith('引文')?1:0
  const members=Array.from({length:count},(_,i)=>({key:'成员'+i,focus:name+(i||''),tool:'source1',skill:'verify'}))
  const plan={reason:'按材料核查',members,issue:'查证签收',criterion:'核实凭据',answer:count?null:answer}
  if(name==='缺议题')delete plan.issue
  if(name==='缺标准')delete plan.criterion
  if(name==='空答复')plan.answer='null'
  if(name==='无答复'||name==='补答复越权'||name==='截断又缺答复')delete plan.answer
  if(name==='截断新增来源')plan.sourceRequest={kind:'file',need:'新增',purpose:'核对'}
  if(name==='未授权工具')plan.members=[{key:'甲',focus:'越权',skill:'verify',tool:'shell'}]
  send(plan)
}else if(d.stage==='member'&&d.quoteOptions){
  assert.deepEqual(Object.keys(d).sort(),['finding','quoteOptions','stage'])
  assert.ok(!prompt.includes('错误摘录'))
  assert.equal(d.quoteOptions.Q3,'20:15 仓库已交给承运人。')
  if(name==='引文越界')send({quoteId:'Q99'})
  else if(name==='引文改票')send({quoteId:'Q3',nominate:'他人'})
  else if(name==='引文不足')send({quoteId:null})
  else send({quoteId:'Q3'})
}else if(d.stage==='member'){
  send({finding:name,quote:'错误摘录',nominate:'成员0',dissent:'仍需查证',next:'等待凭据',needsCheck:true})
}else if(d.stage==='deliver'){
  if(name==='补答复越权')send({...answer,question:'要授权吗',options:['是','否']})
  else send(answer)
}else if(d.stage==='review'){
  assert.equal(d.assignment.criterion,'核对凭证')
  assert.equal(d.issue,name==='缺议题'?name:'查证签收')
  assert.equal(d.criterion,name==='缺标准'?'核对凭证':'核实凭据')
  if(name==='引文定位'){
    assert.equal(d.reports[0].opinion.quote,'20:15 仓库已交给承运人。')
    assert.equal(d.reports[0].opinion.dissent,'仍需查证')
    assert.equal(d.reports[0].opinion.nominate,'成员0')
  }
  send({accept:name!=='截断复核拒绝',reason:'核查完毕',next:'',useful:[],proofId:'P1',outcome:'wait',repairKind:name==='截断复核拒绝'?'citation':'none'})
}else throw Error('unexpected stage')
`
test('规划或成员异常只修正当前步骤，保留原验收条件和异议并通过独立复核',opts,async t=>{
  const {client,page,errors}=await desktop(t,earlyErrors)
  for(const [name,kind,stages] of [
    ['缺议题','plan_scope','plan review'],['缺标准','plan_scope','plan review'],
    ['截断重做','plan_format','plan plan review'],['空答复','direct_answer','plan deliver review'],
    ['无答复','direct_answer','plan deliver review'],['引文定位','member_quote','plan member member deliver review']
  ]){
    const {team,steps,id}=await run(client,name,true,stages)
    assert.equal(team.calls,steps.length)
    assert.equal(team.repair.kind,kind)
    assert.equal(team.repair.extraCalls,kind==='plan_scope'?0:1)
    assert.equal(team.check.outcome,'wait')
    if(kind==='plan_format')assert.equal(steps[0].prompt.split('\n').at(-1),steps[1].prompt.split('\n').at(-1))
    if(name==='缺标准'){
      await page.evaluate(id=>{location.hash='item/'+id},id)
      await page.locator('.team-card').last().waitFor()
      assert.match(await page.locator('.team-card').last().textContent(),/本机修正未额外调用模型/)
    }
  }
  assert.deepEqual(errors,[])
})
test('无法确认引文、二次错误、权限变化、调用不足均不得提交，服务故障不重发',opts,async t=>{
  const {client}=await desktop(t,earlyErrors)
  for(const [name,stages] of [
    ['再次截断','plan plan'],['截断又缺答复','plan plan'],['截断新增来源','plan plan'],
    ['截断超额','plan plan'],['截断复核拒绝','plan plan review'],['补答复越权','plan deliver'],
    ['引文越界','plan member member'],['引文改票','plan member member'],['引文不足','plan member member'],
    ['引文超额','plan member'],['服务故障','plan'],['无效文本','plan'],['未授权工具','plan']
  ]){
    const {rows}=await run(client,name,false,stages)
    if(stages==='plan'||name==='引文超额')assert.equal(rows('repair_start').length,0)
  }
})
