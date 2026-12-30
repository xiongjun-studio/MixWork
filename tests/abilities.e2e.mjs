import {setTimeout as wait} from 'node:timers/promises'
import {test} from 'node:test'
import assert from 'node:assert/strict'
import {desktop} from './desktop-fixture.mjs'

const opts={skip:process.platform==='win32',timeout:60000}
async function round(page,client,input,provider='offline'){
  await page.selectOption('[data-model]',provider)
  const i=await page.locator('.team-card').count()
  await page.fill('.composer textarea',input)
  await page.click('.team-toggle')
  await page.click('.send')
  const card=page.locator('.team-card').nth(i)
  await card.waitFor()
  const id=page.url().split('#item/')[1].split('/')[0]
  const thread=await client.invoke({op:'detail',id})
  const event=thread.events.filter(e=>e.kind==='team_round').at(-1)
  return {id,card,team:event.detail,revision:event.seq}
}
const sheet=(n,except='已撤销')=>'A'+n+' 未签收\nB'+n+' 未签收 '+except+'\nC'+n+' 已签收'

test('能力库按事项显示真实技能、成员和学习依据，停用后与原对话同步',opts,async t=>{
  const {page,client,errors}=await desktop(t)
  for(const n of [17,18])await round(page,client,sheet(n))
  const {id}=await round(page,client,sheet(19))
  const snapshot=()=>client.invoke({op:'abilities',id})
  const audit=await client.invoke({op:'verify'})
  const current=await snapshot()
  const team=current.scopes[0].teams[0]
  assert.equal(team.skills[0].passed,2)
  assert.ok(team.roster.length)
  for(const field of ['training','witnesses','quote','material','opinion','cases'])assert.ok(!JSON.stringify(current).includes('"'+field+'"'))
  await page.click('.abilities-link')
  await page.waitForSelector('.ability-row.skill')
  assert.match(await page.innerText('#abilities'),/已启用/)
  assert.deepEqual(await client.invoke({op:'verify'}),audit)
  if(process.env.MIXWORK_ABILITY_SCREENSHOT)await page.screenshot({path:process.env.MIXWORK_ABILITY_SCREENSHOT})
  await page.click('[data-ability="agent"]')
  assert.equal(await page.locator('article .ability-row.skill').count(),0)
  await page.click('[data-ability="skill"]')
  await page.setViewportSize({width:390,height:820})
  assert.ok(await page.locator('#abilities').evaluate(e=>e.scrollWidth<=e.clientWidth))
  await page.click('article [data-act="skill-stop"]')
  await page.click('#stopSkill')
  await page.getByText(/已手动停用/).first().waitFor()
  assert.equal((await snapshot()).scopes[0].teams[0].skills.length,0)
  await page.selectOption('#abilityItem',id)
  await page.waitForURL('**/#abilities/'+id)
  assert.equal(await page.getAttribute('[data-ability="skill"]','aria-pressed'),'true')
  await page.click('article header a')
  await page.waitForSelector('.team-card')
  assert.equal(await page.locator('.skill-entry').count(),0)
  assert.deepEqual(errors,[])
})

test('归档、依据变化和停用操作仅影响对应事项',opts,async t=>{
  const {page,client,errors}=await desktop(t)
  const a=await round(page,client,sheet(31))
  await page.click('#library a[href="#home"]')
  await page.waitForSelector('.welcome-title')
  const b=await round(page,client,sheet(47))
  const scopes=async id=>(await client.invoke({op:'abilities',id})).scopes
  assert.equal((await scopes()).length,2)
  await client.invoke({op:'archive',id:a.id})
  assert.deepEqual((await scopes()).map(s=>s.id),[b.id])
  assert.equal((await scopes(a.id))[0].archived,1)
  await client.invoke({op:'restore',id:a.id})
  const old=(await scopes(a.id))[0].teams[0]
  await client.invoke({op:'memory_change',id:a.id,revision:0,change:{
    action:'add',kind:'rule',subject:'签收要求',value:'需另附回执',days:0}})
  assert.deepEqual((await scopes(a.id))[0].teams,[])
  assert.deepEqual((await client.invoke({op:'detail',id:a.id})).skillOrigins,[])
  await assert.rejects(client.invoke({op:'skill_stop',id:a.id,provider:old.actor,origin:old.skills[0].origin,revision:old.revision}),/依据已变化/)
  assert.equal((await scopes(b.id))[0].teams[0].skills.length,1)
  assert.deepEqual(errors,[])
})

const model=String.raw`
const d=JSON.parse(require('node:fs').readFileSync(0,'utf8').trim().split('\n').at(-1))
const assert=require('node:assert/strict')
const send=o=>console.log(JSON.stringify(o))
const answer={title:'核对结果',summary:'待复查',body:'还需要新的回执。',question:'',options:[]}
if(d.stage==='plan'){
  assert.deepEqual(d.capabilities.tool.map(t=>t.id),d.available)
  const tool=d.available.filter(k=>k.startsWith('source')).at(-1)
  const members=tool?[{key:'查收',focus:'核对回执',skill:'verify',tool}]:[]
  send({members,reason:'单独核对',issue:'追踪回执',criterion:'获取有效回执',answer:tool?null:answer})
}else if(d.stage==='member'){
  assert.equal(d.records.length,1)
  assert.equal(d.records[0].kind,d.task.tool)
  assert.ok(!d.assignment&&!d.input&&!d.goal&&!d.lineSource)
  if(d.task.tool==='source2'){
    assert.equal(d.records[0].text,'南门回执')
    assert.ok(!JSON.stringify(d).includes('北门清单'))
  }
  send({quote:d.records[0].text,finding:'核对原文',nominate:'查收',dissent:'',next:'追踪回执'})
}else if(d.stage==='deliver')send(answer)
else if(d.stage==='review')send({accept:true,reason:'需新回执',proofId:'P1',useful:d.reports.map(r=>r.memberId),next:'',outcome:'wait'})
else throw Error('unexpected call')
`
test('来源快照生成独立的只读工具，来源暂停后不再分配',opts,async t=>{
  const {page,client,errors}=await desktop(t,model)
  const {id}=await client.invoke({op:'goal_create',spec:{target:'持续核对回执',criterion:'核对凭证',provider:'fixture',
    file:'',source:'manual',period:60,budget:10,hours:24,nonce:'auto-tools'}})
  const scope=async()=> (await client.invoke({op:'abilities',id})).scopes[0]
  async function finished(n){
    for(let i=0;i<300;i++){
      const d=await client.invoke({op:'detail',id})
      if(d.goal.used>=n&&d.goal.state!=='running'){
        assert.equal(d.goal.state,'active',d.item.error||d.goal.reason)
        return d.events.findLast(e=>e.kind==='team_round').detail
      }
      await wait(40)
    }
    assert.fail('本轮未完成')
  }
  const change=async change=>client.invoke({op:'channel_change',id,version:(await client.invoke({op:'channels',id})).version,change})
  async function add(label,text){
    const {channels}=await change({action:'add',kind:'inbox',label,location:''})
    const {key,revision}=channels.at(-1)
    const send=(sequence,text)=>client.invoke({op:'channel_input',id,key,revision,input:{
      schema:'mixwork.input/v1',eventId:'input.'+sequence,sequence,operation:'snapshot',text}})
    await send(1,text)
    return {key,send}
  }
  await finished(1)
  const first=await add('采购','北门清单')
  assert.equal((await finished(2)).reports[0].task.tool,'source1')
  const second=await add('回执单','南门回执')
  assert.equal((await finished(3)).reports[0].task.tool,'source2')
  assert.equal((await scope()).sources.length,2)
  await page.click('.abilities-link')
  await page.click('[data-ability="tool"]')
  await page.getByText(/上次使用成员 查收/).waitFor()
  assert.doesNotMatch(await page.innerText('#abilities'),/北门清单|南门回执/)
  await change({action:'pause',key:second.key})
  assert.equal((await scope()).sources[1].enabled,0)
  assert.deepEqual((await scope()).teams,[])
  await first.send(2,'北门新清单')
  const round=await finished(4)
  assert.equal(round.reports[0].task.tool,'source1')
  assert.ok(!round.capabilities.available.tool.some(t=>t.id==='source2'))
  await page.locator('article .tool').filter({hasText:'已暂停'}).waitFor()
  await page.getByText('管理来源').click()
  await page.waitForSelector('#goalChannels')
  assert.ok((await client.invoke({op:'verify'})).ok)
  assert.deepEqual(errors,[])
})
