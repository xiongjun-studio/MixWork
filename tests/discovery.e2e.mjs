import {test} from 'node:test'
import assert from 'node:assert/strict'
import {desktop} from './desktop-fixture.mjs'

test('goal discoveries show current source lines, link the receipt and update on new evidence',
  {timeout:45000,skip:process.platform==='win32'},async t=>{
  const {page,action,client,errors}=await desktop(t)
  await action('goal-new')
  await page.fill('#goalTarget','持续核对夜班交接，发现遗漏与冲突')
  await page.selectOption('#goalBudget','10')
  await page.selectOption('#goalSource','manual')
  await action('goal-create')
  await page.waitForSelector('.goal-result')
  assert.equal(await page.locator('.discovery-entry').count(),0)
  const id=page.url().split('#item/')[1]
  const current=()=>client.invoke({op:'channels',id})
  const {version}=await current()
  const {channels:[{key,revision}]}=await client.invoke({op:'channel_change',id,version,
    change:{action:'add',kind:'inbox',label:'夜班交接单',location:''}})
  const send=(sequence,text)=>client.invoke({op:'channel_input',id,key,revision,input:{
    schema:'mixwork.input/v1',eventId:'night.'+sequence,sequence,operation:'snapshot',text}})
  const pending='- [ ] 核对订单 A17 的签收记录'
  const repeated='已通知仓库检查地址'
  const {receipt}=await send(1,['接收人：甲','接收人：乙',pending,repeated,repeated].join('\n'))
  await page.locator('.goal-result').nth(1).waitFor()
  await action('goal-discovery')
  const body=page.locator('#goalDiscovery')
  assert.equal(await body.locator('.discovery-card').count(),3)
  assert.equal(await body.getByText('夜班交接单').count(),3)
  await body.getByText('接收人：乙').waitFor()
  await body.getByText(pending).waitFor()
  if(process.env.MIXWORK_DISCOVERY_SCREENSHOT)await page.screenshot({path:process.env.MIXWORK_DISCOVERY_SCREENSHOT})
  await action('goal-evidence')
  await page.locator('#event-'+receipt+'[open] pre[data-loaded]').waitFor()
  assert.ok((await page.locator('#event-'+receipt+' pre').textContent()).includes(pending))
  assert.equal((await current()).used,2)
  await page.setViewportSize({width:390,height:820})
  await action('goal-discovery')
  assert.ok(await body.evaluate(el=>el.scrollWidth<=el.clientWidth))
  await send(2,['接收人：甲',pending,repeated].join('\n'))
  await body.getByText('持续出现').waitFor()
  await body.getByText(/2 条旧线索未再出现/).waitFor()
  assert.equal(await body.locator('.discovery-card').count(),1)
  assert.equal(await body.getByText('接收人：乙').count(),0)
  await page.locator('.goal-result').nth(2).waitFor()
  assert.equal((await current()).used,3)
  assert.deepEqual(errors,[])
})
