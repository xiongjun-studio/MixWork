import {test} from 'node:test'
import assert from 'node:assert/strict'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const fixture=String.raw`
const prompt=require('node:fs').readFileSync(0,'utf8')
const d=JSON.parse(prompt.trim().split('\n').at(-1))
const send=o=>console.log(JSON.stringify(o))
const n=d.round
const method=d.goal==='更换方法'
if(d.stage!=='plan'&&('teamSuggestion' in d||prompt.includes('teamSuggestion')))throw Error('history leaked')
if(d.stage==='plan'){
  const weak={key:'对照',focus:'核对数量',tool:'input',skill:'compare'}
  const core={key:'签收',focus:'确认收件',tool:'input',skill:'verify'}
  const plan={reason:'分开核对',issue:'核对清单',criterion:'标出缺失数量和签收凭证',members:[weak,core]}
  if(method&&n>=3)weak.alternatives=[{skill:'clarify',tool:'input'}]
  if(d.teamSuggestion){
    if(d.teamSuggestion.key!=='对照'||d.teamSuggestion.verified!==Math.min(2,n-3))throw Error('bad suggestion')
    if(d.goal==='按需参与')plan.standby='对照'
    if(d.goal==='改了分工'){plan.standby='对照';weak.focus='核对退回原因'}
  }
  send(plan)
}else if(d.stage==='member'){
  const dissent=d.assignment.note.includes('分歧')&&d.task.key==='签收'
  const quote=d.task.key==='签收'?'签收单'+n:'数量'+n
  send({quote,finding:'核对本批凭证',nominate:'签收',dissent:dissent?'凭证需要再次确认':'',
    needsCheck:dissent,next:'核对新增签收单'})
}else if(d.stage==='deliver'){
  send({title:'签收记录',summary:'已核对',body:'尚缺外部回执。',question:'',options:[]})
}else if(d.stage==='review'){
  const useful=d.reports.filter(r=>r.task.key==='签收'||(r.task.skill==='clarify'&&n!==5)).map(r=>r.memberId)
  send({accept:true,reason:'缺少回执',useful,proofId:'P1',next:'',outcome:'wait'})
}else throw Error('unexpected call')
`
const opts={timeout:45000,skip:process.platform==='win32'}
async function open(client,target){
  const {id}=await client.invoke({op:'goal_create',spec:{target,criterion:'核对凭证',provider:'fixture',
    file:'',source:'manual',period:60,budget:10,hours:24,nonce:target},attachments:[{name:'交接.txt',text:'签收单1 数量1'}]})
  let version
  return {id,async round(n){
    if(n>1)await client.invoke({op:'goal_note',id,version,note:'签收单'+n+' 数量'+n+(target==='按需参与'&&n===5?' 分歧':'')})
    for(let i=0;i<350;i++){
      const d=await client.invoke({op:'detail',id})
      if(d.goal.used===n&&d.goal.state!=='running'){
        assert.equal(d.goal.state,'active',d.item.error)
        version=d.goal.version
        const o=d.events.findLast(e=>e.kind==='goal_outcome')
        const team=d.events.findLast(e=>e.kind==='team_round').detail
        const a=o.detail.adaptation
        assert.equal(team.owner,'签收')
        assert.equal(team.check.accept,true)
        assert.equal(team.calls,d.events.filter(e=>e.run===o.run&&e.kind==='team_step').length)
        assert.equal(!!a,d.events.some(e=>e.run===o.run&&e.kind==='team_trial'))
        return {a,team,seq:o.seq}
      }
      await wait(30)
    }
    throw Error('timeout')
  }}
}

for(const target of ['按需参与','更换方法'])test('goal staffing verifies and rolls back '+target,opts,async t=>{
  const {client,page,action,errors}=await desktop(t,fixture)
  const g=await open(client,target)
  const outcomes=[]
  for(let n=1;n<=6;n++){
    const {a,team,seq}=await g.round(n)
    outcomes.push(seq)
    const standby=target==='按需参与'
    assert.equal(a?.action,[undefined,undefined,'observe','retain','rollback',undefined][n-1],'round '+n)
    if(a){
      assert.equal(a.kind,'team')
      assert.deepEqual(a.baseline,outcomes.slice(0,2))
      assert.deepEqual(a.passed,outcomes.slice(2,n-1))
    }
    assert.equal(team.calls,standby&&[3,4].includes(n)?4:5)
    if(standby&&a){
      assert.equal(team.organization.reserve,'对照')
      assert.equal(team.organization.initial,1)
      assert.equal(team.organization.activated,n===5)
      assert.deepEqual(team.voters,['签收'])
      if(n===5)assert.ok(team.reports[1].reserve)
    }else{
      assert.equal(team.organization.initial,2)
      assert.equal(team.reports[0].task.skill,a?'clarify':'compare')
      assert.equal(team.reports[0].task.tool,'input')
    }
  }
  const report=await client.invoke({op:'goal_metrics',days:30})
  assert.deepEqual(report.teamAdjustments,{trials:2,retained:1,discarded:0,rolled_back:1})
  assert.equal(report.adjustments.trials,0)
  assert.equal(report.current.advanced,0)
  assert.equal(report.current.calls,target==='按需参与'?28:30)
  assert.ok((await client.invoke({op:'verify'})).ok)
  await page.goto('http://mixwork.test/#item/'+g.id)
  await page.setViewportSize({width:390,height:810})
  await action('goal-plan')
  const plan=page.locator('#goalPlan')
  await plan.locator('summary').filter({hasText:'第 5 轮'}).click()
  assert.match(await plan.innerText(),/协作调整.*撤回调整/)
  assert.ok(await plan.evaluate(el=>el.scrollWidth<=el.clientWidth))
  await page.keyboard.press('Escape')
  await page.goto('http://mixwork.test/#watch')
  await page.click('.goal-metrics [data-key=progress]')
  assert.match(await page.locator('#measureDetail').innerText(),/试用协作调整 2 轮，保留 1 次/)
  assert.deepEqual(errors,[])
})

test('a planner veto or changed assignment keeps all members',opts,async t=>{
  const {client}=await desktop(t,fixture)
  for(const target of ['需要全员','改了分工']){
    const g=await open(client,target)
    for(const n of [1,2,3]){
      const {a,team}=await g.round(n)
      assert.equal(a,null)
      assert.equal(team.organization.initial,2)
    }
  }
})
