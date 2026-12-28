import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFile,writeFile} from 'node:fs/promises'
import {join} from 'node:path'
import {desktop} from './desktop-fixture.mjs'

const opts={skip:process.platform==='win32',timeout:50000}
test('goal setup gives the draft room and keeps launch accessible while the fields scroll',opts,async t=>{
  const {page,action,errors}=await desktop(t)
  await page.setViewportSize({width:1360,height:850})
  await action('goal-new')
  const panel=page.locator('#panel')
  const target=page.locator('#goalTarget')
  const launch=page.locator('[data-act="goal-create"]')
  assert.ok((await panel.boundingBox()).width>=720)
  assert.ok((await target.boundingBox()).height>=150)
  assert.ok((await page.locator('#goalProvider').boundingBox()).height>=38)
  const draft='持续核对交接记录\n逐条说明缺失的证据'
  const criterion='保留未完成事项\n列出重复项'
  await target.fill(draft)
  await page.fill('#goalCriterion',criterion)
  await page.setViewportSize({width:760,height:540})
  await page.selectOption('#goalSource','file')
  const body=panel.locator('.goal-setup')
  await body.evaluate(el=>{el.scrollTop=0})
  const before=await launch.boundingBox()
  assert.ok(before.y>0&&before.y+before.height<=540)
  await body.evaluate(el=>{el.scrollTop=el.scrollHeight})
  assert.ok(await body.evaluate(el=>el.scrollTop>0&&el.scrollWidth<=el.clientWidth))
  assert.deepEqual(await launch.boundingBox(),before)
  await launch.click()
  await page.waitForSelector('#goalFile:focus')
  assert.equal(await target.inputValue(),draft)
  assert.equal(await page.inputValue('#goalCriterion'),criterion)
  await page.keyboard.press('Escape')
  await page.setViewportSize({width:1360,height:850})
  await action('settings')
  assert.ok((await panel.boundingBox()).width<600)
  assert.deepEqual(errors,[])
})

test('the objective UI scopes a file, observes, pauses, renews and stops',opts,async t=>{
  const {page,client,dir,action,errors}=await desktop(t)
  const path=join(dir,'test.md')
  await writeFile(path,'- [ ] 夜班交接\n- [ ] 夜班交接\n- 已完成')
  await action('goal-new')
  await page.fill('#goalTarget','持续检查交接记录，减少重复和遗漏')
  await page.fill('#goalCriterion','指出重复记录，保留尚未处理的事项')
  await page.selectOption('#goalSource','file')
  await page.fill('#goalFile',path)
  await page.selectOption('#goalPeriod','1')
  await page.selectOption('#goalBudget','3')
  assert.equal(await page.locator('#goalProvider').inputValue(),'preview')
  if(process.env.MIXWORK_GOAL_SETUP)await page.screenshot({path:process.env.MIXWORK_GOAL_SETUP})
  await action('goal-create')
  await page.locator('.goal-result').first().waitFor()
  const id=page.url().split('#item/')[1]
  const detail=()=>client.invoke({op:'detail',id})
  assert.equal((await detail()).goal.used,1)
  assert.match(await page.locator('.goal-strip').innerText(),/交叉检查/)
  assert.match(await page.locator('.reply .prose').innerText(),/有 1 行/)
  if(process.env.MIXWORK_GOAL_SCREENSHOT)await page.screenshot({path:process.env.MIXWORK_GOAL_SCREENSHOT})
  await action('goal-pause')
  await page.waitForSelector('[data-act="goal-resume"]')
  await writeFile(path,'- [ ] 交接记录 2')
  await action('goal-resume')
  await action('goal-confirm')
  await page.locator('.goal-result').nth(1).waitFor()
  assert.equal((await detail()).goal.used,2)
  await page.fill('[name="input"]','确认收件人变更，检查有没有遗漏')
  await page.click('.send')
  await page.waitForSelector('[data-act="goal-renew"]')
  assert.equal((await detail()).goal.used,3)
  await action('goal-renew')
  await action('goal-confirm')
  await page.waitForSelector('[data-act="goal-pause"]')
  await page.getByText('材料没有变化，继续等待',{exact:true}).first().waitFor()
  assert.equal((await detail()).goal.used,0)
  await page.fill('[name="input"]','交班记录已更新')
  await page.click('.send')
  await page.locator('.goal-result').nth(3).waitFor()
  await action('goal-info')
  await action('goal-stop')
  await action('goal-confirm')
  await page.locator('.goal-line').getByText('已结束').waitFor()
  assert.equal((await detail()).goal.state,'done')
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  await page.setViewportSize({width:390,height:800})
  assert.equal(await page.evaluate(()=>document.querySelector('#page').scrollWidth<=innerWidth),true)
  assert.deepEqual(errors,[])
})

const program=String.raw`
const fs=require('node:fs')
const d=JSON.parse(fs.readFileSync(0,'utf8').trim().split('\n').at(-1))
fs.appendFileSync(process.argv[2],JSON.stringify(d)+'\n')
if(d.stage==='plan'){
  if(d.goal==='慢任务')setTimeout(()=>{},30000)
  else console.log(JSON.stringify({issue:'检查冲突',criterion:'列出两个选项',reason:'现有信息足够直接分析',members:[],
    answer:{title:'核对',summary:'本轮核对',body:'提交两个方案。',question:d.decisions.length?'':'如何选择？',options:d.decisions.length?[]:['先保证覆盖','先减少打扰']}}))
}else if(d.stage==='review'){
  const evidence=d.goal==='错引'?{proof:'无此依据'}:{proofId:'P1'}
  console.log(JSON.stringify({accept:true,useful:[],reason:'已核查',...evidence,outcome:'complete',next:''}))
}else throw Error('unexpected operation')
`
test('a decision wakes the same goal, bad proofs fail closed and a pause cancels inference',opts,async t=>{
  const {page,dir,action,errors,client}=await desktop(t,program)
  const start=async title=>{
    await action('goal-new')
    await page.fill('#goalTarget',title)
    await page.selectOption('#goalProvider','fixture')
    assert.match(await page.locator('.goal-info').innerText(),/18 次/)
    await action('goal-create')
    await page.getByRole('heading',{name:title,exact:true}).first().waitFor()
  }
  await start('分析两种选择')
  await page.waitForSelector('.choices')
  await page.click('[data-opt="0"]')
  await page.click('.choices .primary')
  await page.locator('.goal-line').getByText('已结束').waitFor()
  const calls=async()=> (await readFile(join(dir,'calls'),'utf8')).trim().split('\n').map(s=>JSON.parse(s))
  const done=await calls()
  assert.deepEqual(done.map(x=>x.stage),['plan','review','plan','review'])
  assert.deepEqual(done[1].proofOptions,{P1:'提交两个方案。'})
  assert.equal(done[0].proofOptions,undefined)
  assert.match(await page.locator('.team-card').last().textContent(),/验收引文\s*提交两个方案。/)
  assert.match(done[2].decisions[0].text,/先保证覆盖/)
  await start('错引')
  await page.waitForSelector('.notice.failed')
  assert.equal(await page.locator('.reply').count(),0)
  await start('慢任务')
  await page.waitForSelector('.working')
  await action('goal-pause')
  await page.locator('.goal-line').getByText('已暂停').waitFor()
  await page.waitForSelector('.notice.cancelled')
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.deepEqual(errors,[])
})


test('file goal uses original line positions for planning, inspection, delivery and review',opts,async t=>{
  const {page,dir,client,action,errors}=await desktop(t)
  const rows=['A17 未签收','B17 未签收 已撤销','','D17 未签收']
  const path=join(dir,'handoff.txt')
  await writeFile(path,rows.join('\r\n')+'\r\n')
  await action('goal-new')
  await page.fill('#goalTarget','核对当批未签收记录，排除已撤销、已作废')
  await page.selectOption('#goalSource','file')
  await page.fill('#goalFile',path)
  await page.selectOption('#goalBudget','1')
  await action('goal-create')
  await page.locator('.goal-result').first().waitFor()
  const id=page.url().split('#item/')[1]
  const {events}=await client.invoke({op:'detail',id})
  const signal=events.find(e=>e.kind==='goal_signal')
  const stages=[]
  for(const {seq} of events.filter(e=>e.kind==='team_step')){
    const {stage,prompt}=await client.invoke({op:'event',id,seq})
    const data=JSON.parse(prompt.split('\n').at(-1))
    assert.deepEqual(data.lineSource,{seq:signal.seq,part:'sample',rows})
    assert.match(prompt,/末项是第 4 行/)
    if(stage==='member'){
      assert.match(prompt,/"selectedLines":null,"quote":/)
      assert.match(prompt,/不能跨行/)
    }
    if(stage==='deliver')assert.ok(data.reports.every(r=>!r.selectedLines&&!r.inspection))
    stages.push(stage)
  }
  assert.deepEqual([...new Set(stages)],['plan','member','deliver','review'])
  const team=events.find(e=>e.kind==='team_round').detail
  assert.deepEqual(team.reports.find(r=>r.selectedLines).selectedLines,[1,4])
  assert.deepEqual(team.library.entries[0].rule.except,['已撤销'])
  assert.ok((await client.invoke({op:'verify'})).ok)
  assert.deepEqual(errors,[])
})

test('external coordinator sees structural hints only at planning and reviewer checks evidence independently',opts,async t=>{
  const fixture=String.raw`
const prompt=require('node:fs').readFileSync(0,'utf8')
const data=JSON.parse(prompt.trim().split('\n').at(-1))
if(data.stage==='plan'){
  require('node:assert/strict').deepEqual(data.assignment.discovery,[{kind:'conflict',source:1,lines:[2,3],status:'new'}])
  if(!prompt.includes('不得让用户投票决定事实'))throw Error('missing evidence guidance')
  console.log(JSON.stringify({issue:'核实签收主体',criterion:'说明证据缺口',reason:'同一字段有两种值',members:[],
    answer:{title:'待核实',summary:'接收人存疑',body:'第 2、3 行不同，需核对签收凭证。',question:'',options:[]}}))
}else if(data.stage==='review'){
  if('discovery' in data.assignment||!prompt.includes('不能要求人裁决事实'))throw Error('review should be independent')
  console.log(JSON.stringify({accept:true,useful:[],reason:'核对原文后等待凭证',proofId:'P1',outcome:'wait',next:''}))
}else throw Error('unexpected stage')
`
  const {page,dir,client,action,errors}=await desktop(t,fixture)
  const path=join(dir,'clues.txt')
  await writeFile(path,'交接编号：A17\n接收人：林岚\n接收人：赵明')
  await action('goal-new')
  await page.fill('#goalTarget','只核对交接材料')
  await page.selectOption('#goalSource','file')
  await page.fill('#goalFile',path)
  await page.selectOption('#goalProvider','fixture')
  await action('goal-create')
  await page.locator('.goal-result').first().waitFor()
  const id=page.url().split('#item/')[1]
  const {events,goal,item}=await client.invoke({op:'detail',id})
  assert.equal(goal.used,1)
  assert.equal(goal.state,'active')
  assert.equal(item.question,'')
  assert.equal(events.filter(e=>e.kind==='team_step').length,2)
  assert.equal(goal.discovery.items[0].head,events.find(e=>e.kind==='channel_sample').seq)
  assert.deepEqual(errors,[])
})
