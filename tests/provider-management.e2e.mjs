import {test} from 'node:test'
import assert from 'node:assert/strict'
import {join,resolve} from 'node:path'
import {writeFile,readFile} from 'node:fs/promises'
import {setTimeout as wait} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

const opts={timeout:40000,skip:process.platform==='win32'}
const example=resolve('examples/provider-v1.mjs')
const spec={label:'研发助手',command:process.execPath,args:[example],deployment:'internal',
  protocol:'mixwork.provider/v1',structured:true,enabled:true,timeoutSeconds:20,maxConcurrency:1}
const goal=provider=>({target:'测试新服务',criterion:'验证离线答复',source:'file',file:resolve('examples/发货补证示例.txt'),
  provider,period:60,hours:1,budget:3,nonce:'verify-provider'})
async function until(fn){
  for(let i=0;i<160;i++){
    const doc=await fn()
    if(doc)return doc
    await wait(40)
  }
  throw Error('timeout')
}
async function result(client,id){
  const doc=await until(async()=>{
    const doc=await client.invoke({op:'detail',id})
    if(doc.events.some(e=>['result','failed'].includes(e.kind)))return doc
  })
  assert.equal(doc.item.error,'')
  return doc
}

test('register, test and select an internal CLI, preserve draft and enforce goal bindings',opts,async t=>{
  const {page,client,errors}=await desktop(t)
  const invoke=client.invoke
  const button=key=>page.locator('[data-provider-action="'+key+'"]').first()
  const click=key=>button(key).click()
  const shot=async key=>{
    if(process.env.MIXWORK_PROVIDER_SHOTS)await page.locator('#panel').screenshot({path:join(process.env.MIXWORK_PROVIDER_SHOTS,'provider-'+key+'.png')})
  }
  await page.fill('.composer textarea','验证私有服务')
  await page.click('#rail [data-act=settings]')
  await page.click('[data-act=provider-manage]')
  await click('add')
  await page.fill('#providerLabel',spec.label)
  await page.fill('#providerCommand',spec.command)
  await page.fill('#providerArgs',example)
  await page.selectOption('#providerProtocol',spec.protocol)
  await page.selectOption('#providerDeployment',spec.deployment)
  await page.fill('#providerTimeout','20')
  await shot('setup')
  await click('save')
  await click('test')
  await page.getByText(/测试通过/).first().waitFor()
  await click('use')
  await shot('ready')
  await page.click('#panel [data-act=close]')
  const provider=await page.inputValue('[data-model]')
  assert.match(provider,/^mw\./)
  assert.equal(await page.inputValue('.composer textarea'),'验证私有服务')
  await page.click('.send')
  await page.waitForURL(/#item\//)
  const chat=await result(client,page.url().split('#item/')[1])
  assert.match(JSON.stringify(chat),/自研 CLI 离线演示/)
  assert.ok(chat.events.some(e=>e.title==='模型处理进度'))
  const {id}=await invoke({op:'goal_create',spec:goal(provider)})
  const doc=await result(client,id)
  assert.equal(doc.goal.state,'active')
  const data=await invoke({op:'provider_catalog'})
  assert.equal(data.entries[0].bound,true)
  assert.equal(data.entries[0].health.ok,true)
  assert.ok(data.models.find(m=>m.id==='fixture'))
  assert.ok(!JSON.stringify(data.models).includes(example))
  const change={op:'provider_save',revision:data.revision,id:provider}
  const disable={...change,spec:{...spec,enabled:false}}
  await assert.rejects(invoke(disable),/暂停/)
  await invoke({op:'goal_control',id,version:doc.goal.version,action:'pause'})
  await assert.rejects(invoke({...change,spec:{...spec,args:[]}}),/绑定/)
  const off=await invoke(disable)
  const paused=await invoke({op:'detail',id})
  await assert.rejects(invoke({op:'goal_control',id,version:paused.goal.version,action:'resume'}),/不可用/)
  const remove={op:'provider_remove',revision:off.revision,id:provider}
  await assert.rejects(invoke(remove),/绑定/)
  await invoke({op:'goal_control',id,version:paused.goal.version,action:'stop'})
  assert.equal((await invoke(remove)).entries.length,0)
  assert.deepEqual(errors,[])
})

test('a chat-only service never silently switches to another service when following a goal',opts,async t=>{
  const {client,page,action,errors}=await desktop(t)
  const data=await client.invoke({op:'provider_save',revision:0,id:null,spec:{...spec,structured:false,protocol:'text'}})
  const id=data.entries[0].id
  await page.reload()
  await page.selectOption('[data-model]',id)
  await page.fill('.composer textarea','每周核对一次报名情况')
  await action('goal-track')
  assert.equal(await page.inputValue('#goalProvider'),'')
  assert.match(await page.innerText('.goal-method-warning'),/研发助手/)
  assert.equal(await page.isDisabled('[data-act=goal-create]'),true)
  await page.selectOption('#goalProvider','preview')
  assert.equal(await page.isEnabled('[data-act=goal-create]'),true)
  await page.keyboard.press('Escape')
  assert.equal(await page.inputValue('[data-model]'),id)
  assert.deepEqual(errors,[])
})

test('chat-only CLI, failed probes, revision conflicts and responsiveness during a probe',opts,async t=>{
  const {client:{invoke},dir}=await desktop(t)
  const script=join(dir,'probe.cjs'),record=join(dir,'started')
  await writeFile(script,"const fs=require('fs');const prompt=fs.readFileSync(0,'utf8');fs.writeFileSync(process.argv[2],prompt);console.error('PRIVATE_DIAGNOSTIC');setTimeout(()=>console.log('BAD_REPLY'),1300)")
  const text={...spec,args:[script,record],structured:false,protocol:'text'}
  const save={op:'provider_save',revision:0,id:null,spec:text}
  await assert.rejects(invoke({...save,spec:{...text,args:['--api-key','never-save']}}),/密钥/)
  const data=await invoke(save)
  await assert.rejects(invoke(save),/变化/)
  const id=data.entries[0].id
  await assert.rejects(invoke({op:'goal_create',spec:goal(id)}),/不支持/)
  await assert.rejects(invoke({op:'submit',provider:id,input:'保密',collaborate:true,nonce:'team'}),/不支持/)
  await assert.rejects(invoke({op:'submit',provider:'fixture',input:'保密',collaborate:true,reviewer:id,nonce:'cross'}),/复核/)
  const probe={op:'provider_test',revision:data.revision,id}
  const running=invoke(probe)
  const prompt=await until(()=>readFile(record,'utf8').catch(()=>null))
  assert.doesNotMatch(prompt,/保密/)
  assert.match(prompt,/OK/)
  await assert.rejects(invoke(probe),/正在测试/)
  await assert.rejects(invoke({...probe,op:'provider_remove'}),/调用/)
  const check=await running
  assert.equal(check.entries[0].health.ok,false)
  assert.doesNotMatch(JSON.stringify(check),/PRIVATE_DIAGNOSTIC|BAD_REPLY/)
  assert.equal((await invoke({...save,id,revision:check.revision,spec:{...text,args:['-e','console.log("OK")']}})).entries[0].health,null)
  assert.equal((await invoke({...probe,revision:check.revision+1})).entries[0].health.ok,true)
})

test('bound reviewer, serial task execution and a nonzero exit after result',opts,async t=>{
  const {client,dir}=await desktop(t)
  const {invoke}=client
  const script=join(dir,'serial.cjs'),log=join(dir,'calls.log')
  const source=[
    "const fs=require('node:fs'),file=process.argv[2],r=JSON.parse(fs.readFileSync(0,'utf8'))",
    "const record=s=>fs.appendFileSync(file,s+'\\n')",
    "record('start')",
    "setTimeout(()=>{record('end');console.log(JSON.stringify({type:'result',output:'测试内容'}));if(r.stage==='probe')process.exitCode=1},280)"
  ].join('\n')
  await writeFile(script,source)
  const data=await invoke({op:'provider_save',revision:0,spec:{...spec,args:[script,log]}})
  const provider=data.entries[0].id
  const pending=await Promise.all(['A','B'].map(input=>invoke({op:'submit',provider,input,nonce:input})))
  await Promise.all(pending.map(({id})=>result(client,id)))
  assert.equal(await readFile(log,'utf8'),'start\nend\nstart\nend\n')
  const chk=await invoke({op:'provider_test',revision:1,id:provider})
  assert.equal(chk.entries[0].health.ok,false)
  assert.match(chk.entries[0].health.message,/调用失败/)
  const main=(await invoke({op:'provider_save',revision:2,spec:{...spec,label:'主服务'}})).entries[1].id
  const {id}=await invoke({op:'goal_create',spec:{...goal(main),reviewer:provider}})
  const doc=await result(client,id)
  assert.equal(doc.goal.reviewer,provider)
  await assert.rejects(invoke({op:'provider_remove',revision:3,id:provider}),/绑定/)
  await invoke({op:'goal_control',id,version:doc.goal.version,action:'stop'})
  assert.equal((await invoke({op:'provider_remove',revision:3,id:provider})).entries.length,1)
})
