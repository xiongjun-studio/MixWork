import {test} from 'node:test'
import assert from 'node:assert/strict'
import {desktop} from './desktop-fixture.mjs'
import {batch,pairGoal} from './pair-workflow.mjs'
import {stock,inventory,expected} from './transfer-workflow.mjs'

const fixture=String.raw`
const assert=require('node:assert/strict')
const prompt=require('node:fs').readFileSync(0,'utf8').trim()
const d=JSON.parse(prompt.split('\n').at(-1))
const send=x=>console.log(JSON.stringify(x))
const isStock=d.goal.includes('库存')
if(isStock){
  assert.doesNotMatch(prompt,/订单号=XA|XA[1-4]\d|到账清单|compare-list-|mixed_number_v1/)
  assert.doesNotMatch(JSON.stringify(d),/订单号|金额|pairing|training/)
}
if(d.stage==='plan'){
  send({issue:'核对清单',criterion:'核对差异',reason:'直接比对',members:[],
    answer:{title:'清单核对',summary:'仍需核实',body:'请核对两份原始记录。',question:'',options:[]}})
}else if(d.stage==='review'){
  assert.equal(d.pairMethod,undefined)
  const rowCheck=isStock?${JSON.stringify(expected)}:{key:'订单号',field:'金额',same:[[1,2]],different:[[2,1]],left:[3],right:[3]}
  if(isStock&&d.pairLists)assert.match(prompt,/第一份清单有效行号仅有 \[1, 2, 4\]/)
  if(d.input.includes('KB92')||(d.input.includes('KB82')&&!prompt.includes('重新独立复核，按原文完整标注')))rowCheck.left=[3]
  send({accept:true,reason:'按原文核查',outcome:'wait',proofId:'P1',next:'',useful:[],...(d.pairLists?{rowCheck}:{})})
}else throw Error('unexpected stage')
`
const opts={timeout:60000,skip:process.platform==='win32'}
const current=async g=>(await g.ask('abilities')).scopes[0].teams[0]
async function round(g,n,rows,action,calls=2){
  const {doc,team}=await g.run(n,rows)
  assert.equal(doc.goal.state,'active',doc.item.error||doc.goal.reason)
  assert.deepEqual(team.skillEvents.map(s=>s.action),action?[action]:[])
  assert.equal(team.calls,calls)
  if(calls===3)assert.equal(team.repair.kind,'row_coverage')
  const seq=doc.events.filter(e=>e.kind==='team_step').at(-2).seq
  const {prompt}=await g.ask('event',{seq})
  const plan=JSON.parse(prompt.split('\n').at(-1))
  assert.equal(!!plan.pairMethod,action==='used')
  assert.equal(!!team.reconciliation,action==='used')
  if(action==='used'&&team.library.pairing.borrowed){
    assert.deepEqual(plan.pairMethod,{key:expected.key,field:expected.field})
    assert.deepEqual(team.reconciliation.rows,expected)
    assert.equal(team.reconciliation.recipe,undefined)
  }
  return team
}
test('仅借用已实际使用的方法，目标独立验证、停用和撤回，不传递业务数据或转借',opts,async t=>{
  const service=await desktop(t,fixture)
  const {page,errors}=service
  async function start(nonce,action){
    const g=await pairGoal(service,'fixture',10,stock(1),{...inventory,nonce})
    await round(g,1)
    const team=await round(g,2,stock(1),action)
    if(!action)assert.ok(!team.library.pairing)
    else{
      const skill=(await current(g)).skills[0]
      assert.equal(skill.passed,0)
      assert.equal(skill.borrowed,true)
    }
    return g
  }
  const source=await pairGoal(service)
  for(const [n,action] of [[1,null],[2,'created'],[3,'tested'],[4,'activated']])
    await round(source,n,batch(n-1),action)
  await start('control')
  const used=await round(source,5,batch(4),'used')
  assert.equal(used.reconciliation.recipe,'mixed_number_v1')
  const donor=await current(source)
  assert.equal(donor.skills[0].reusable,true)
  const conflict=await start('conflict','created')
  await round(conflict,3,stock(8),'tested',3)
  await round(conflict,4,stock(9),'withdrawn',3)
  await round(conflict,5,stock(2))
  const pending=await start('pending','created')
  const target=await start('inventory','created')
  await round(target,3,stock(2),'tested')
  await round(target,4,stock(3),'activated')
  await source.ask('skill_stop',{provider:donor.actor,revision:donor.revision,origin:donor.skills[0].origin})
  await round(pending,3,stock(2),'withdrawn')
  await round(target,5,stock(4),'used')
  await start('norelay')
  await page.evaluate(id=>{location.hash='abilities/'+id},target.id)
  const skill=page.locator('article .ability-row.skill')
  await skill.waitFor()
  assert.equal(await page.inputValue('#abilityItem'),target.id)
  await page.click('[data-ability="skill"]')
  assert.match(await skill.innerText(),/借用方法，本目标独立验证/)
  assert.match(await skill.innerText(),/按货品编码核对数量/)
  await page.setViewportSize({width:390,height:650})
  assert.ok(await page.locator('#abilities').evaluate(e=>e.scrollWidth<=e.clientWidth))
  if(process.env.MIXWORK_TRANSFER_SHOT)await page.screenshot({path:process.env.MIXWORK_TRANSFER_SHOT})
  await skill.locator('[data-act="skill-stop"]').click()
  await page.click('#stopSkill')
  await page.getByText(/已手动停用/).first().waitFor()
  await round(target,6,stock(5))
  assert.ok((await target.ask('verify')).ok)
  assert.deepEqual(errors,[])
})
