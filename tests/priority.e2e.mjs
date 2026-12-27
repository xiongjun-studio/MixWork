import {test} from 'node:test'
import assert from 'node:assert/strict'
import {desktop} from './desktop-fixture.mjs'

test('priority explains the evidence and links a later comparison without claiming resolution',
  {timeout:45000,skip:process.platform==='win32'},async t=>{
  const {page,action,client,errors}=await desktop(t)
  await action('goal-new')
  await page.fill('#goalTarget','持续核对接收人和签收记录')
  await page.selectOption('#goalBudget','10')
  await page.selectOption('#goalSource','manual')
  await action('goal-create')
  await page.locator('.goal-result').first().waitFor()
  const id=page.url().split('#item/')[1]
  const current=()=>client.invoke({op:'channels',id})
  const rounds=async()=> (await client.invoke({op:'detail',id})).events.filter(e=>e.kind==='team_round')
  const {version}=await current()
  const {channels:[{key,revision}]}=await client.invoke({op:'channel_change',id,version,
    change:{action:'add',kind:'inbox',label:'夜班交接单',location:''}})
  const send=(sequence,text)=>client.invoke({op:'channel_input',id,key,revision,input:{
    schema:'mixwork.input/v1',eventId:'night.'+sequence,sequence,operation:'snapshot',text}})
  const {receipt}=await send(1,'接收人：甲\n接收人：乙\n- [ ] 核对订单')
  await page.locator('.goal-result').nth(1).waitFor()
  const first=(await rounds()).at(-1)
  const a=first.detail.assessment
  assert.equal(a.kind,'conflict')
  assert.equal(a.gap,'evidence')
  assert.equal(a.head,receipt)
  const card=page.locator('#team-'+first.seq)
  assert.match(await card.locator('summary').innerText(),/第 2 轮协作/)
  await card.locator('summary').click()
  const priority=card.locator('.team-priority')
  await priority.waitFor()
  const text=await priority.textContent()
  for(const part of ['本轮优先核对','建议方法','接收人：甲','接收人：乙','夜班交接单','还缺证据','后续验收','凭证不全时',a.why,a.need,a.verify]){
    assert.ok(part&&text.includes(part),part)
  }
  if(process.env.MIXWORK_PRIORITY_SCREENSHOT){
    await priority.evaluate(el=>el.scrollIntoView({block:'center'}))
    await page.screenshot({path:process.env.MIXWORK_PRIORITY_SCREENSHOT})
  }
  await priority.locator('a').click()
  await page.locator('#event-'+receipt+'[open] pre[data-loaded]').waitFor()
  await card.locator('summary').click()
  const second=await send(2,'接收人：甲\n- [ ] 核对订单')
  await page.locator('.goal-result').nth(2).waitFor()
  const latest=(await rounds()).at(-1)
  assert.equal(latest.detail.followup.state,'absent')
  assert.equal(latest.detail.followup.prior,first.seq)
  assert.equal(latest.detail.followup.head,second.receipt)
  const next=page.locator('#team-'+latest.seq)
  await next.locator('summary').click()
  const follow=next.locator('.priority-followup')
  assert.match(await follow.innerText(),/未再出现这条线索，仍需核实问题是否解决/)
  assert.equal(await follow.locator('a').last().getAttribute('href'),'#item/'+id+'/event/'+second.receipt)
  await page.setViewportSize({width:390,height:820})
  assert.ok(await next.evaluate(el=>el.scrollWidth<=el.clientWidth))
  await follow.locator('a').first().click()
  await page.locator('#event-'+first.seq+'[open]').waitFor()
  assert.equal((await current()).used,3)
  assert.deepEqual(errors,[])
})

const coordinator=String.raw`
const prompt=require('node:fs').readFileSync(0,'utf8')
const data=JSON.parse(prompt.trim().split('\n').at(-1))
const assert=require('node:assert/strict')
if(data.stage==='plan'){
  assert.deepEqual(data.assignment.discovery,[])
  const quote=data.goal==='错误引用'?'原始目标':'仓库已交给承运人'
  console.log(JSON.stringify({issue:'暂停指令与交运时间可能冲突',criterion:'找出需要核对的凭证',members:[],reason:'原文可直接定位',
    priority:{quote,why:'可能存在交运窗口冲突',gap:'capability',need:'缺少读取承运凭证的能力',method:'verify',verify:'对照暂停送达时间和签收时间'},
    answer:{title:'核对',summary:'核查凭证',body:'核对原始凭证。',question:'',options:[]}}))
}else if(data.stage==='review'){
  assert.equal(data.assignment.discovery,undefined)
  if(data.goal==='错误引用')assert.equal(data.priority,undefined)
  else {
    assert.match(prompt,/未证明合规/)
    assert.equal(data.priority.head,undefined)
    assert.equal(data.priority.label,undefined)
    assert.deepEqual(data.priority.lines,[3])
  }
  console.log(JSON.stringify({accept:true,proofId:'P1',outcome:'wait',reason:'复核交运疑点',next:'',useful:[],priorityOk:data.goal!=='复核不采纳'}))
}else throw Error('extra call')
`
test('semantic priority requires a cited observation and its own acceptance without extra access or tasks',
  {timeout:30000,skip:process.platform==='win32'},async t=>{
    const {writeFile}=await import('node:fs/promises')
    const {join}=await import('node:path')
    const {setTimeout:pause}=await import('node:timers/promises')
    const {client,dir}=await desktop(t,coordinator)
    const file=join(dir,'dispatch.txt')
    await writeFile(file,'客户要求暂停发货。\n\n仓库已交给承运人。')
    for (const target of ['核查履约','复核不采纳','错误引用']){
      const {id}=await client.invoke({op:'goal_create',spec:{target,criterion:'记录疑点',source:'file',file,
        provider:'fixture',period:60,hours:1,budget:3,nonce:target}})
      let result
      for(let i=0;i<200;i++){
        result=await client.invoke({op:'detail',id})
        if(result.events.some(e=>e.kind==='goal_outcome'))break
        await pause(25)
      }
      const {events,goal}=result
      assert.equal(goal.state,'active')
      assert.equal(goal.used,1)
      assert.equal(goal.channelCount,1)
      assert.equal(goal.budget,3)
      assert.equal(events.filter(e=>e.kind==='team_step').length,2)
      const team=events.find(e=>e.kind==='team_round').detail
      if(target==='核查履约'){
        assert.equal(team.assessment.kind,'semantic')
        assert.equal(team.assessment.gap,'capability')
        assert.deepEqual(team.assessment.lines,[3])
        assert.equal(team.assessment.head,events.find(e=>e.kind==='channel_sample').seq)
      }else{
        assert.equal(team.assessment,undefined)
        assert.equal(events.filter(e=>e.kind==='priority_skipped').length,1)
      }
      assert.equal(team.followup,undefined)
    }
    assert.ok((await client.invoke({op:'verify'})).ok)
  })

test('handoff lets people read highlighted lines, return and add evidence without losing drafts or spending a round on navigation',
  {timeout:30000,skip:process.platform==='win32'},async t=>{
  const {page,client,action,errors}=await desktop(t)
  await action('goal-new')
  await page.fill('#goalTarget','持续核对接收人和签收记录')
  await page.selectOption('#goalBudget','5')
  await action('goal-create')
  await page.locator('.goal-result').first().waitFor()
  const id=page.url().split('#item/')[1]
  const current=()=>client.invoke({op:'channels',id})
  const {channels:[{key,revision}]}=await client.invoke({op:'channel_change',id,version:(await current()).version,
    change:{action:'add',kind:'inbox',label:'夜班交接单',location:''}})
  const send=(sequence,text)=>client.invoke({op:'channel_input',id,key,revision,input:{
    schema:'mixwork.input/v1',eventId:'handoff.'+sequence,sequence,operation:'snapshot',text}})
  const raw='夜班记录 A17\r\n\r\n接收人：林岚\r\n接收人：赵明\r\n- [ ] 补录签收时间\r\n请核对交接凭证'
  await send(1,raw)
  const need=page.locator('.next-evidence')
  await need.waitFor()
  assert.equal(await page.locator('.team-card[open]').count(),0)
  assert.match(await need.innerText(),/还需核对/)
  const draft=page.locator('.dock textarea')
  await draft.fill('手头这份凭证尚未签字')
  // Losing focus on pointer down must not resize the conversation before pointer up.
  const height=()=>page.locator('#conversation').evaluate(el=>el.clientHeight)
  const focusedHeight=await height()
  await draft.blur()
  assert.equal(await height(),focusedHeight)
  await draft.focus()
  assert.doesNotMatch(await page.locator('.reply .prose').last().innerText(),/静音|关键提醒漏接/)
  const original=page.url()
  const screenshot=async name=>{
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve(true)))))
    if(process.env.MIXWORK_READER_SHOTS)await page.screenshot({path:process.env.MIXWORK_READER_SHOTS+'/'+name+'.png'})
  }
  await need.getByText('查看依据').click()
  const marks=page.locator('.source-reader .marked small')
  await marks.first().waitFor()
  assert.deepEqual(await marks.allTextContents(),['3','4'])
  assert.equal(page.url(),original)
  await screenshot('reader')
  await page.keyboard.press('Escape')
  await page.locator('.reader-bar').waitFor({state:'detached'})
  assert.equal(await draft.inputValue(),'手头这份凭证尚未签字')
  await page.setViewportSize({width:390,height:812})
  await need.scrollIntoViewIfNeeded()
  await screenshot('phone')
  await action('goal-discovery')
  await page.locator('.discovery-card').last().locator('button').click()
  await marks.first().waitFor()
  assert.deepEqual(await marks.allTextContents(),['5'])
  await action('goal-return')
  assert.ok(await page.locator('#goalDiscovery').isVisible())
  assert.equal(await page.evaluate(()=>document.activeElement.dataset.lines),'[5]')
  await page.keyboard.press('Escape')
  await page.locator('#panel').waitFor({state:'hidden'})
  await need.getByText('查看依据').click()
  await page.locator('.reader-add').waitFor()
  await screenshot('phone-reader')
  await page.locator('.reader-add').click()
  assert.ok(await draft.evaluate(t=>document.activeElement===t))
  assert.equal(await draft.inputValue(),'手头这份凭证尚未签字')
  assert.match(await page.locator('#goalNoteHint').innerText(),/剩余 3 轮/)
  const narrowHeight=await height()
  await draft.blur()
  assert.equal(await height(),narrowHeight)
  await draft.focus()
  assert.equal((await current()).used,2)
  assert.ok(await page.evaluate(()=>document.querySelector('#page').scrollWidth<=innerWidth))
  await page.locator('[aria-label="提交材料"]').click()
  await page.locator('.goal-result').nth(2).waitFor()
  assert.equal((await current()).used,3)
  assert.equal(await draft.inputValue(),'')
  await draft.focus()
  assert.match(await page.locator('#goalNoteHint').innerText(),/替换上次补充/)
  await client.invoke({op:'channel_change',id,version:(await current()).version,change:{action:'pause',key}})
  await need.waitFor({state:'detached'})
  assert.deepEqual(errors,[])
})

test('home draft becomes a goal only on confirmation and its channels are one click away', {timeout:30000,skip:process.platform==='win32'},async t=>{
  const {page,action,client,errors}=await desktop(t)
  await page.setViewportSize({width:390,height:812})
  const draft=page.locator('.composer textarea')
  const oversized='交'.repeat(1630)
  await draft.fill(oversized)
  await action('goal-track')
  assert.equal(await page.locator('#goalTarget').inputValue(),oversized)
  assert.match(await page.locator('#goalLength').innerText(),/超出 30/)
  await page.locator('#panel [data-act="close"]').click()
  assert.equal(await draft.inputValue(),oversized)
  const idea='持续核对夜班记录'
  await draft.fill(idea)
  if(process.env.MIXWORK_READER_SHOTS)await page.screenshot({path:process.env.MIXWORK_READER_SHOTS+'/home.png'})
  await action('goal-track')
  assert.equal(await page.locator('#goalTarget').inputValue(),idea)
  assert.equal(await page.locator('#goalProvider').inputValue(),'preview')
  await action('goal-create')
  await page.locator('.goal-result').waitFor()
  const id=page.url().split('#item/')[1]
  await action('goal-sources')
  await page.locator('[data-channel="add"]').waitFor()
  assert.equal((await client.invoke({op:'channels',id})).used,1)
  assert.ok(await page.locator('#goalChannels').evaluate(el=>el.scrollWidth<=el.clientWidth))
  assert.deepEqual(errors,[])
})
