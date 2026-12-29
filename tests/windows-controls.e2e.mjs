import {test} from 'node:test'
import assert from 'node:assert/strict'
import {desktop} from './desktop-fixture.mjs'

// Exercise the Windows UI in Chromium using the isolated desktop bridge.
// No change to the host platform, provider configuration or live workspace.
test('Windows selectors support pointer, keyboard, long names and forced colors',
 {timeout:40000,skip:process.platform==='win32'},async t=>{
  const {page,action,errors}=await desktop(t)
  await page.addInitScript(()=>Object.defineProperty(navigator,'platform',{value:'Win32'}))
  await page.reload()
  await page.waitForSelector('html.windows .picker select')
  const popup=await page.evaluate(()=>CSS.supports('appearance:base-select')&&CSS.supports('selector(::picker(select))'))
  if(popup){
    await page.click('.picker select')
    await page.locator('.picker select:open option[value="fixture"]').click()
    assert.equal(await page.locator('.picker .chosen').textContent(),'测试分析器')
    await page.click('#filter')
    await page.locator('#filter:open option[value="done"]').click()
    assert.equal(await page.inputValue('#filter'),'done')
  }
  await action('goal-new')
  await page.fill('#goalTarget','保留当前输入')
  if(popup){
    await page.focus('#goalBudget')
    await page.keyboard.press('Space')
    await page.waitForSelector('#goalBudget:open')
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('Enter')
    assert.equal(await page.inputValue('#goalBudget'),'5')
    await page.click('#goalHours')
    await page.keyboard.press('Escape')
    assert.ok(await page.locator('#panel[open]').count())
    assert.equal(await page.inputValue('#goalTarget'),'保留当前输入')
  }
  await page.setViewportSize({width:760,height:540})
  await page.selectOption('#goalSource','file')
  await page.locator('[data-act=goal-pick] svg').waitFor()
  await page.locator('#goalProvider').evaluate(el=>{
    el.selectedOptions[0].textContent='内部分析服务'.repeat(22)
  })
  assert.ok(await page.locator('.goal-setup').evaluate(el=>el.scrollWidth<=el.clientWidth))
  if(popup){
    await page.click('#goalProvider')
    const bounds=await page.locator('#goalProvider:open option:checked').boundingBox()
    assert.ok(bounds.x>=0&&bounds.x+bounds.width<=760&&bounds.height>36)
    await page.keyboard.press('Escape')
  }
  await page.keyboard.press('Escape')
  await page.setViewportSize({width:1100,height:740})
  await action('settings')
  const radio=page.locator('.provider input[value=offline]')
  await radio.check()
  assert.equal(await radio.evaluate(el=>getComputedStyle(el).appearance),'none')
  await action('provider-manage')
  await page.click('[data-provider-action=add]')
  const check=page.locator('#providerStructured')
  await check.focus()
  const initial=await check.isChecked()
  await page.keyboard.press('Space')
  assert.equal(await check.isChecked(),!initial)
  await page.emulateMedia({forcedColors:'active'})
  assert.notEqual(await check.evaluate(el=>getComputedStyle(el).appearance),'none')
  assert.notEqual(await page.locator('#providerProtocol').evaluate(el=>getComputedStyle(el).appearance),'base-select')
  assert.deepEqual(errors,[])
})
