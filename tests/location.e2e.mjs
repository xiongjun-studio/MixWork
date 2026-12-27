// Chrome substitutes the native dialogs. Real host and SQLite transfer tests
// are in location.rs, snapshot.rs and tests/daemon.rs.
import {test} from 'node:test'
import assert from 'node:assert/strict'
import {desktop} from './desktop-fixture.mjs'

test('首次使用可取消选择，确认前不切换，备份保留草稿，失败可重试',async t=>{
  let epoch=0,plan,failed=false,applied=[],cancel=true
  const home='D:\\MixWork 试用\\MixWork-Data'
  function native(name,args){
    if(name==='location_status')return {active:epoch?home:null,home,epoch}
    if(name==='location_plan'){
      if(cancel){cancel=false;return null}
      return plan={action:args.action,existing:args.action==='open',token:'once-'+args.action,source:epoch?home:null,target:'D:\\项目 甲\\新工作区'}
    }
    if(name==='location_apply'){
      assert.deepEqual(args,{token:plan.token})
      applied.push(plan.action)
      if(plan.action==='backup')return {saved:'D:\\备份\\副本'}
      if(plan.action==='restore'&&!failed){failed=true;throw Error('备份校验失败')}
      return {active:home,epoch:++epoch}
    }
  }
  const {page,action,errors}=await desktop(t,null,null,native)
  await page.setViewportSize({width:760,height:540})
  await page.waitForSelector('.location-start')
  if(process.env.MIXWORK_FIRST_SCREEN)await page.screenshot({path:process.env.MIXWORK_FIRST_SCREEN})
  const move=key=>page.click('[data-move="'+key+'"]')
  await move('open')
  await page.waitForSelector('[aria-busy=false].location-manager')
  await move('open')
  await page.waitForSelector('[data-move-confirm]')
  await page.click('[data-move-back]')
  assert.deepEqual(applied,[])
  await move('default')
  await page.waitForSelector('.composer textarea')
  assert.deepEqual(applied,['default'])
  await page.setViewportSize({width:1120,height:760})
  await page.fill('.composer textarea','请保留这条草稿')
  await action('settings')
  await page.click('#storageSettings summary')
  await move('backup')
  await page.click('[data-move-confirm]')
  await page.waitForSelector('.location-review [role=status]:has-text("已保存")')
  await move('migrate')
  assert.match(await page.locator('[data-move-confirm]').innerText(),/草稿/)
  await page.click('[data-move-back]')
  await move('restore')
  await page.click('[data-move-confirm]')
  await page.waitForSelector('.location-manager .storage-error:has-text("校验失败")')
  assert.equal(await page.inputValue('.composer textarea'),'请保留这条草稿')
  await move('restore')
  await page.click('[data-move-confirm]')
  await page.waitForSelector('.composer textarea')
  await page.waitForSelector('#panel',{state:'hidden'})
  assert.equal(await page.inputValue('.composer textarea'),'')
  assert.deepEqual(applied,['default','backup','restore','restore'])
  assert.deepEqual(errors,[])
})
