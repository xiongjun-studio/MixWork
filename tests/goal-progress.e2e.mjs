import {test} from 'node:test'
import {readFile} from 'node:fs/promises'
import assert from 'node:assert/strict'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const model=String.raw`
const fs=require('node:fs')
const prompt=fs.readFileSync(0,'utf8')
const d=JSON.parse(prompt.trim().split('\n').at(-1))
const send=o=>console.log(JSON.stringify(o))
const note=d.assignment.note
const repeated=d.goal==='连续核对'
const overflow=d.goal==='服务中断'
if(overflow&&d.stage==='plan'){
  fs.appendFileSync(process.argv[2],prompt.includes('本轮请精简输出')?'brief\n':'normal\n')
  process.stdout.write('a'.repeat(2*1024*1024+1))
}else if(d.stage==='plan'){
  if(repeated&&d.round===3&&!prompt.includes('前两轮答复相同'))throw Error('missing refocus')
  if(note&&prompt.includes('前两轮答复相同'))throw Error('stale strategy')
  send({issue:'核对清单'+d.round,criterion:'列出凭证',reason:'核对原件',members:[],
        answer:{title:'核对结果',summary:'已检查',body:note?'签收单号 R-112。':'仍缺少回执。',question:'',options:[]}})
}else if(d.stage==='review'){
  let reason='已检查'
  if(!repeated){
    if(!fs.existsSync(process.argv[2])){
      fs.writeFileSync(process.argv[2],'first')
      reason='冗余'.repeat(301)
    }else if(!prompt.includes('精简复核')||prompt.includes('冗余'))throw Error('review leak')
  }
  send({accept:true,reason,useful:[],proofId:'P1',outcome:note?'complete':repeated?'advance':'wait',next:note?'':'核对清单'+(d.round+1)})
}else throw Error('unexpected stage')
`
const opts={timeout:30000,skip:process.platform==='win32'}
async function open(t,target){
  const harness=await desktop(t,model)
  const {client,page}=harness
  const {id}=await client.invoke({op:'goal_create',spec:{target,criterion:'核对单号',provider:'fixture',file:'',
    source:'manual',period:60,budget:5,hours:24,nonce:target}})
  async function settled(round){
    for(let i=0;i<250;i++){
      const d=await client.invoke({op:'detail',id})
      if(d.goal.used===round&&d.goal.state!=='running')return d
      await wait(30)
    }
    throw Error('goal timeout')
  }
  const first=await settled(1)
  await page.goto('http://mixwork.test/#item/'+id)
  return {...harness,first,id,settled}
}

test('stalled work retains its review, changes focus once and wakes only for new material',opts,async t=>{
  const {id,page,action,client,first,settled,errors}=await open(t,'连续核对')
  assert.equal(first.goal.task,'核对清单2')
  for(let n=2;n<=3;n++){
    await page.locator('#goalTop p').filter({hasText:'核对清单'+n}).waitFor()
    await action('goal-pause')
    await action('goal-resume')
    await action('goal-confirm')
    const d=await settled(n)
    assert.equal(d.goal.state,'active',d.item.error)
    const outcome=d.events.findLast(e=>e.kind==='goal_outcome').detail
    assert.equal(outcome.review.outcome,'advance')
    assert.equal(outcome.progress.action,n===2?'refocus':'wait')
    assert.equal(d.goal.task,n===2?'核对清单3':'')
  }
  await page.setViewportSize({width:390,height:800})
  await page.reload()
  assert.match(await page.locator('#goalTop').innerText(),/连续核对没有新结果/)
  await action('goal-plan')
  const plan=page.locator('#goalPlan')
  assert.match(await plan.innerText(),/跟进调整/)
  assert.ok(await plan.evaluate(e=>e.scrollWidth<=e.clientWidth))
  await page.keyboard.press('Escape')
  const d=await settled(3)
  await client.invoke({op:'goal_note',id,version:d.goal.version,note:'签收记录 R-112'})
  assert.equal((await settled(4)).goal.state,'done')
  assert.ok((await client.invoke({op:'verify'})).ok)
  assert.deepEqual(errors,[])
})

test('only an independently checked replacement review survives the length limit',opts,async t=>{
  const {first,page,errors}=await open(t,'复核说明过长')
  assert.equal(first.goal.state,'active',first.item.error)
  const team=first.events.find(e=>e.kind==='team_round').detail
  assert.equal(team.calls,3)
  assert.equal(team.repair.kind,'review_format')
  assert.equal(team.check.reason,'已检查')
  await page.locator('.team-card summary').click()
  assert.match(await page.locator('.team-repair').innerText(),/复核说明缺失或过长/)
  assert.deepEqual(errors,[])
})

test('oversize output pauses, user-confirmed retry requests brevity and a repeat is visible',opts,async t=>{
  const {first,id,client,dir,action,page,errors,settled}=await open(t,'服务中断')
  assert.equal(first.goal.state,'failed')
  assert.match(await page.locator('#goalTop').innerText(),/精简输出/)
  await action('goal-retry')
  assert.equal(await readFile(dir+'/calls','utf8'),'normal\n')
  await action('goal-confirm')
  const d=await settled(2)
  assert.equal(d.goal.state,'failed')
  assert.equal(d.events.filter(e=>e.kind==='team_round').length,0)
  assert.equal(d.events.findLast(e=>e.kind==='goal_signal').detail.strategy,'brief')
  assert.deepEqual(d.events.findLast(e=>e.kind==='goal_outcome').detail.failure,{kind:'output_limit',count:2})
  await page.reload()
  assert.match(await page.locator('#goalTop').innerText(),/连续中断 2 次/)
  assert.equal(await readFile(dir+'/calls','utf8'),'normal\nbrief\n')
  assert.ok((await client.invoke({op:'verify'})).ok)
  assert.deepEqual(errors,[])
})
