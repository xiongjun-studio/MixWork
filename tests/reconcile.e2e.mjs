import {test} from 'node:test'
import assert from 'node:assert/strict'
import {desktop} from './desktop-fixture.mjs'
import {batch,pairGoal} from './pair-workflow.mjs'

const opts={timeout:45000,skip:process.platform==='win32'}
const fixture=String.raw`
const fs=require('node:fs'),assert=require('node:assert/strict')
const prompt=fs.readFileSync(0,'utf8').trim()
const d=JSON.parse(prompt.split('\n').at(-1))
const send=x=>console.log(JSON.stringify(x))
if(d.pairLists){
  assert.equal(d.pairLists.left[0].length,2)
  assert.ok(!JSON.stringify(d.pairLists).includes('head'))
  assert.ok(prompt.includes('不得在标题'))
}
const paired=d.input.includes('到账清单')
const rows={key:'订单号',field:'金额',same:[[1,2]],different:[[2,1]],left:[3],right:[3]}
assert.equal(d.reconciliation,undefined)
assert.equal(d.rowCheck,undefined)
assert.equal(d.pairing,undefined)
assert.equal(d.training,undefined)
if(d.stage==='plan'){
  if(d.pairMethod)assert.deepEqual(d.pairMethod,{key:'订单号',field:'金额'})
  send({issue:'核对订单金额',criterion:'核对差异',reason:'按订单比对',members:[],
    answer:{title:'清单核对',summary:'仍需核实',body:paired?'第二条订单金额不同，请核对两份原始记录。':'暂缺第二份清单。',question:'',options:[]}})
}else if(d.stage==='review'){
  assert.equal(d.pairMethod,undefined)
  if(d.input.includes('XA42')&&d.pairLists?.left[0][1].includes('XA42')){
    assert.deepEqual(d.pairLists.left.map(x=>x[0]),[1,2,4])
    Object.assign(rows,{same:[[2,3]],different:[[1,2]],left:[4],right:[1]})
  }
  const extra=prompt.includes('另在复核对象中返回 rowCheck')?{rowCheck:rows}:{}
  send({accept:true,reason:'按原文核查',outcome:'wait',proofId:'P1',next:'',useful:[],...extra})
}else throw Error('unexpected stage')
`
const summarize=team=>team.skillEvents.map(s=>s.action)
const current=async ask=>(await ask('abilities')).scopes[0].teams[0]
test('两份清单独立验证后可逐行回查，换批后仍能停用',opts,async t=>{
  const service=await desktop(t,fixture)
  const {page,client,errors}=service
  const {run,ask,id}=await pairGoal(service)
  for(const [n,action] of [[1,null],[2,'created'],[3,'tested'],[4,'activated'],[5,'used']]){
    const shuffled=batch(4).map(s=>s.split('\n'))
    const changed=[[shuffled[0][1],shuffled[0][0],'',shuffled[0][2]].join('\n'),
      [shuffled[1][2],shuffled[1][0],shuffled[1][1]].join('\n')]
    const {doc,team}=await run(n,n===5?changed:undefined)
    assert.equal(doc.goal.state,'active',doc.item.error||doc.goal.reason)
    assert.deepEqual(summarize(team),action?[action]:[])
    assert.equal(team.calls,2)
    assert.equal(!!team.reconciliation,n===5)
    const steps=doc.events.filter(e=>e.kind==='team_step')
    assert.equal(steps.length,2*n)
    const step=await client.invoke({op:'event',id,seq:steps.at(-2).seq})
    const plan=JSON.parse(step.prompt.split('\n').at(-1))
    assert.equal(!!plan.pairMethod,n===5)
    if(n>=3)assert.ok(!step.prompt.includes('XA'+(n-2)+'1'))
    if(n>1){
      const skill=(await current(ask)).skills[0]
      assert.equal(skill.passed,Math.min(n-2,2))
      assert.ok(!JSON.stringify(skill).includes('XA'))
    }
  }
  const detail=await ask('detail')
  const {rows,sources}=detail.events.findLast(e=>e.kind==='team_round').detail.reconciliation
  assert.equal(sources.length,2)
  assert.deepEqual(rows,{key:'订单号',field:'金额',same:[[2,3]],different:[[1,2]],left:[4],right:[1]})
  await page.evaluate(id=>{location.hash='item/'+id},id)
  const card=page.locator('.pair-check')
  await card.locator('summary').click()
  assert.equal(await page.locator('.pair-check').count(),1)
  assert.match(await card.innerText(),/1 项不同 · 2 项仅一侧有 · 1 项相同/)
  for(const width of [1300,390]){
    await page.setViewportSize({width,height:900})
    await card.scrollIntoViewIfNeeded()
    assert.ok(await card.evaluate(el=>el.scrollWidth<=el.clientWidth&&el.querySelector('.pair-table').scrollWidth<=el.querySelector('.pair-table').clientWidth))
    if(process.env.MIXWORK_PAIR_SHOT)await card.screenshot({path:process.env.MIXWORK_PAIR_SHOT+'/'+width+'.png'})
  }
  for(const [index,quote] of [[0,'订单号=XA42 金额=90'],[1,'订单号=XA42 金额=95']]){
    await card.locator('.pair-row').nth(1).locator('button').nth(index).click()
    assert.ok((await page.locator('.source-reader .marked').innerText()).includes(quote))
    await page.click('[data-act="goal-return"]')
  }
  await card.locator('.pair-row').nth(2).locator('button').click()
  assert.ok((await page.locator('.source-reader .marked').innerText()).includes('订单号=XA43 金额=50'))
  await page.click('[data-act="goal-return"]')
  await page.setViewportSize({width:1300,height:900})
  const team=page.locator('.team-card').last()
  await team.locator('summary').click()
  await team.locator('[data-act="skill-info"]').click()
  assert.match(await page.locator('.skill-entry').innerText(),/按订单号核对金额/)
  await page.click('[data-act="skill-stop"]')
  await page.click('#stopSkill')
  await page.locator('.skill-entry').waitFor({state:'detached'})
  assert.deepEqual((await current(ask)).skills,[])
  const next=await run(6)
  assert.equal(next.team.reconciliation,undefined)
  assert.deepEqual(summarize(next.team),[])
  assert.ok((await ask('verify')).ok)
  assert.deepEqual(errors,[])
})

test('同一批不增加信用，重复编号撤回，渠道变动需重新学习',opts,async t=>{
  const {run,ask,version}=await pairGoal(await desktop(t,fixture))
  await run(1)
  await run(2)
  assert.deepEqual(summarize((await run(3,batch(1))).team),['held'])
  const [a,b]=batch(3)
  const {team}=await run(4,[a,b+'\n订单号=XA32 金额=25'])
  assert.deepEqual(summarize(team),['withdrawn'])
  assert.equal(team.reconciliation,undefined)
  assert.deepEqual((await current(ask)).skills,[])
  assert.deepEqual(summarize((await run(5)).team),[])
  const c=(await ask('channels')).channels[1]
  await ask('channel_change',{version:await version(),change:{action:'edit',key:c.key,label:'新清单',location:c.location}})
  const {team:again}=await run(6,undefined,true)
  assert.deepEqual(summarize(again),['created'])
  assert.equal(again.skillEvents[0].passed,0)
})

test('遗漏行只重新独立复核一次，继续漏行不计分，冲突直接撤回',opts,async t=>{
  const model=fixture.replace('const extra=',`
    const retry=prompt.includes('重新独立复核，按原文完整标注')
    if(d.input.includes('XA22')&&!retry||d.input.includes('XA32'))rows.same=[]
    if(d.input.includes('XA52'))rows.different=[[2,2]]
    const extra=`)
  const {run,ask}=await pairGoal(await desktop(t,model))
  await run(1)
  await run(2)
  for(const [n,action,calls] of [[3,'tested',3],[4,'held',3],[5,'activated',2],[6,'withdrawn',2]]){
    const {team,doc}=await run(n)
    assert.equal(doc.goal.state,'active',doc.item.error)
    assert.deepEqual(summarize(team),[action])
    assert.equal(team.calls,calls)
    if(calls===3){
      assert.equal(team.repair.kind,'row_coverage')
      const reviews=doc.events.filter(e=>e.kind==='team_step').slice(-2)
      const prompts=await Promise.all(reviews.map(e=>ask('event',{seq:e.seq})))
      assert.deepEqual(prompts.map(e=>e.stage),['review','review'])
      const [first,second]=prompts.map(e=>JSON.parse(e.prompt.split('\n').at(-1)))
      assert.deepEqual(first,second)
      assert.equal(second.rowCheck,undefined)
      assert.equal((await current(ask)).skills[0].passed,1)
    }else assert.equal(team.repair,undefined)
  }
  assert.ok((await ask('verify')).ok)
})
