import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFile} from 'node:fs/promises'
import {join} from 'node:path'
import {desktop} from './desktop-fixture.mjs'

test('desktop watch groups login failures, records resolution, and never resends', {skip:process.platform==='win32',timeout:60000},async t=>{
  const {dir,page,action,client,errors}=await desktop(t)
  const watch=page.locator('.monitor-link')
  await watch.click()
  await page.waitForSelector('#watchPeriod')
  assert.equal((await client.invoke({op:'watch'})).goal.enabled,false)
  await action('watchnow')
  await page.getByText('暂无待处理事项').waitFor()
  await page.selectOption('#watchPeriod','1')
  await page.selectOption('#watchHours','1')
  await action('watchstart')
  await page.waitForSelector('[data-act="watchstop"]')
  const started=await client.invoke({op:'watch'})
  assert.equal(started.goal.period,1)
  assert.ok(started.goal.expires>Date.now())
  await page.locator('#library [href="#home"]').click()
  await page.selectOption('[data-model]','fixture')
  await page.fill('.composer textarea','整理本周工作记录')
  await page.click('.send')
  await page.waitForSelector('.notice.failed')
  await client.invoke({op:'submit',provider:'fixture',input:'分析交接记录',nonce:'another'})
  await client.invoke({op:'submit',provider:'offline',input:'核对上次讨论的结论',nonce:'success'})
  await watch.getByText('2 待处理').waitFor()
  await watch.click()
  await page.getByText('测试分析器 · 需要登录').waitFor()
  assert.equal(await page.locator('.issue').count(),1)
  assert.equal(await page.locator('.issue-line').count(),2)
  if(process.env.MIXWORK_WATCH_SCREENSHOT){
    await page.locator('#toast').waitFor({state:'hidden'})
    await page.screenshot({path:process.env.MIXWORK_WATCH_SCREENSHOT})
  }
  await page.locator('.issue-line a').first().click()
  await page.waitForSelector('.notice.failed')
  await watch.click()
  await action('resolve')
  await page.fill('#handlingNote','已确认账号需要恢复登录，稍后人工跟进。')
  await action('watchresolve')
  await watch.getByText('1 待处理').waitFor()
  await action('watchstop')
  await page.waitForSelector('#watchPeriod')
  const result=await client.invoke({op:'watch'})
  assert.equal(result.goal.enabled,false)
  assert.equal(result.counts.handled,1)
  assert.equal(result.counts.verified,1)
  assert.equal(result.counts.pending,1)
  assert.equal((await client.invoke({op:'verify'})).ok,true)
  assert.equal(await readFile(join(dir,'calls'),'utf8'),'call\ncall\n')
  await page.click('.watch-body h3 a')
  await page.locator('.logrow[href^="#watch/event/"]').first().click()
  await page.waitForSelector('.audit[open]')
  for(const width of [950,810,390]){
    await page.setViewportSize({width,height:850})
    assert.equal(await page.evaluate(()=>{const el=document.querySelector('.watch-scroll');return el.scrollWidth<=el.clientWidth}),true)
  }
  assert.deepEqual(errors,[])
})

