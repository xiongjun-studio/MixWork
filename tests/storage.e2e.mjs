import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFile,realpath,stat,writeFile,rename} from 'node:fs/promises'
import {join,dirname} from 'node:path'
import {desktop} from './desktop-fixture.mjs'

test('工作目录可查看，临时文件按次清理，三类导出可切换且旧文件保留',async t=>{
  const {page,client,dir,action,errors}=await desktop(t,String.raw`
    const fs=require('node:fs')
    fs.readFileSync(0,'utf8')
    fs.writeFileSync('probe.txt','temporary')
    fs.appendFileSync(process.argv[2],JSON.stringify([process.cwd(),process.env.TMPDIR,process.env.MIXWORK_DATA])+'\n')
    console.log(JSON.stringify({title:'位置检查',summary:'完成核验',body:'检查结果 Q-619',options:[]}))
  `)
  page.setDefaultTimeout(6000)
  await page.setViewportSize({width:390,height:812})
  await action('library');await action('settings')
  await page.click('#storageSettings summary')
  await page.waitForSelector('#localExports')
  assert.equal(await page.isChecked('#localExports'),false)
  assert.equal(await realpath(await page.innerText('.storage-path')),await realpath(dir))
  await page.check('#localExports')
  await page.waitForSelector('[data-folder=artifacts]')
  await page.locator('[data-folder=logs]').scrollIntoViewIfNeeded()
  if(process.env.MIXWORK_TEST_SCREENSHOT)await page.screenshot({path:process.env.MIXWORK_TEST_SCREENSHOT})
  assert.ok(await page.locator('#storageSettings').evaluate(e=>e.scrollWidth<=e.clientWidth+1))
  await page.keyboard.press('Escape')
  await page.selectOption('[data-model]','fixture')
  await page.fill('.composer textarea','检查输出位置')
  await page.click('.send')
  await page.waitForSelector('.reply .prose')
  const [cwd,tmp,workspace]=JSON.parse(await readFile(join(dir,'calls'),'utf8'))
  assert.equal(workspace,null)
  assert.equal(await realpath(dirname(cwd)),await realpath(join(dir,'Temp')))
  assert.equal(await realpath(dirname(tmp)),await realpath(dirname(cwd)))
  await assert.rejects(stat(cwd),{code:'ENOENT'})
  const id=page.url().split('#item/')[1]
  assert.ok(id)
  const archive={op:'export',id}
  const paths=[]
  for(const [folder,request] of [
    ['Artifacts',{op:'artifact_export',id,key:'answer',version:1}],
    ['Archives',archive],['Logs',{op:'export',id:null}]
  ]){
    const {file,local}=await client.invoke(request)
    assert.equal(local,true)
    const path=join(dir,folder,file)
    assert.match(await readFile(path,'utf8'),/Q-619/)
    paths.push(path)
  }
  await rename(join(dir,'Logs'),join(dir,'PreviousLogs'))
  await writeFile(join(dir,'Logs'),'keep')
  await assert.rejects(client.invoke({op:'export',id:null}),/Logs/)
  assert.equal(await readFile(join(dir,'Logs'),'utf8'),'keep')
  await client.invoke({op:'storage_exports',enabled:false})
  const {file,local}=await client.invoke(archive)
  assert.equal(local,false)
  assert.match(await readFile(join(dir,file),'utf8'),/Q-619/)
  assert.match(await readFile(paths[1],'utf8'),/Q-619/)
  await assert.rejects(client.invoke({op:'storage_open',folder:'goal',id}))
  await assert.rejects(stat(join(dir,'Workspaces')),{code:'ENOENT'})
  assert.deepEqual(errors,[])
})

test('CLI 失败后清理本次目录，保留异常退出时可能遗留的其他文件',async t=>{
  const {page,dir,client}=await desktop(t,`
    const fs=require('node:fs')
    fs.readFileSync(0,'utf8')
    fs.writeFileSync('partial.txt','partial')
    fs.writeFileSync(process.argv[2],process.cwd())
    process.exitCode=1
  `)
  const {temp}=await client.invoke({op:'storage_info'})
  const sentinel=join(temp,'mixwork-cli-existing')
  await writeFile(sentinel,'keep')
  await page.selectOption('[data-model]','fixture')
  await page.fill('.composer textarea','测试调用失败')
  await page.click('.send')
  await page.waitForSelector('.notice.failed')
  const path=await readFile(join(dir,'calls'),'utf8')
  assert.equal(await realpath(dirname(path)),await realpath(temp))
  await assert.rejects(stat(path),{code:'ENOENT'})
  assert.equal(await readFile(sentinel,'utf8'),'keep')
})

test('目标资料夹仅在点击时请求，父目录重名时保留原文件和目标状态',async t=>{
  const {page,dir,action,client}=await desktop(t)
  await action('goal-new')
  await page.fill('#goalTarget','持续检查本地资料')
  await page.selectOption('#goalSource','manual')
  await action('goal-create')
  await page.waitForSelector('.goal-result')
  const id=page.url().split('#item/')[1]
  const detail=()=>client.invoke({op:'detail',id})
  const {goal}=await detail()
  await action('goal-info')
  const path=join(dir,'Workspaces')
  await assert.rejects(stat(path),{code:'ENOENT'})
  await writeFile(path,'keep')
  await page.click('[data-folder=goal]')
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('Workspaces'),null,{timeout:5000})
  assert.equal(await readFile(path,'utf8'),'keep')
  assert.equal((await detail()).goal.used,goal.used)
})
