// macOS only. Run explicitly with node --test tests/upgrade-storage.mjs.
// All three service runs share one temporary previous-version data directory.
import {test} from 'node:test'
import assert from 'node:assert/strict'
import {spawn} from 'node:child_process'
import {once} from 'node:events'
import {mkdtemp,readFile,rm,stat,writeFile} from 'node:fs/promises'
import {createConnection} from 'node:net'
import {tmpdir} from 'node:os'
import {join,resolve} from 'node:path'
import {setTimeout as wait} from 'node:timers/promises'


const current=resolve(process.env.MIXWORK_TEST_BINARY||'src-tauri/target/debug/mixwork')

async function until(read,ready){
  const end=Date.now()+10000
  do{
    const data=await read()
    if(ready(data))return data
    await wait(30)
  }while(Date.now()<end)
  assert.fail('Timed out waiting for desktop service')
}

async function withService(dir,binary,version,check){
  const env=Object.fromEntries(Object.entries(process.env).filter(([k])=>!k.startsWith('MIXWORK_')))
  const providers=join(dir,'fixture.json')
  await writeFile(providers,JSON.stringify([{id:'offline',label:'离线测试服务',
    command:resolve(process.env.MIXWORK_TEST_PROVIDER||'src-tauri/target/debug/examples/test_provider'),args:[]}]))
  const child=spawn(binary,['--mixwork-service'],{stdio:'inherit',env:{
    ...env,MIXWORK_PROVIDERS_FILE:providers,MIXWORK_DATA:dir,MIXWORK_SEED:'0',MIXWORK_DESKTOP_DOWNLOADS:dir
  }})
  const closed=once(child,'close')
  let sub,completed=false
  try{
    const endpoint=join(dir,'desktop-ipc-v'+version+'.json')
    const {path,key}=await until(async()=>{
      assert.equal(child.exitCode,null,'Desktop service exited before publishing its endpoint')
      try{return JSON.parse(await readFile(endpoint,'utf8'))}
      catch(e){if(e.code!=='ENOENT')throw e}
    },Boolean)
    function send(request){
      const socket=createConnection(path)
      socket.write(JSON.stringify({key,request})+'\n')
      return socket
    }
    sub=send(null)
    await once(sub,'data')
    const result=await check(async request=>{
      const socket=send(request)
      socket.setEncoding('utf8')
      let raw=''
      for await(const chunk of socket)raw+=chunk
      const response=JSON.parse(raw)
      if('Err' in response)throw Error(response.Err)
      return response.Ok
    })
    completed=true
    return result
  }finally{
    sub?.destroy()
    // A failed assertion can leave an active goal keeping this test worker alive.
    if(!completed&&child.exitCode===null)child.kill()
    const timeout=setTimeout(()=>child.kill(),6000)
    const [exit]=await closed
    clearTimeout(timeout)
    if(completed)assert.equal(exit,0,'Service must release the data folder before switching versions')
  }
}

for(const version of [18,19]){
const old=resolve(`output/desktop-v0.${version}/MixWork.app/Contents/MacOS/MixWork`)
test(`v0.${version} → current → v0.${version} retains original storage and can continue a paused goal`,
  {skip:process.platform!=='darwin',timeout:60000},async t=>{
    const dir=await mkdtemp(join(tmpdir(),'MixWork 旧版 测试-'))
    t.after(()=>rm(dir,{recursive:true,force:true}))
    const file=join(dir,'交接 记录.md')
    const db=join(dir,'mixwork.sqlite')
    let chat,goal
    const detail=id=>({op:'detail',id})
    async function pause(call,used){
      const data=await until(()=>call(detail(goal)),d=>d.goal.state==='active'&&d.goal.used===used)
      await call({op:'goal_control',id:goal,version:data.goal.version,action:'pause'})
    }
    async function snapshot(call){
      const conversation=await call(detail(chat))
      const {entries}=await call({op:'memory',id:chat})
      const answer=await call({op:'artifact_read',id:chat,key:'answer',version:1})
      const {files}=await call({op:'artifacts',id:chat})
      assert.equal(files.find(f=>f.key==='answer').locked,true)
      const d=await call(detail(goal))
      assert.equal(d.goal.state,'paused')
      const audit=await call({op:'verify'})
      assert.equal(audit.ok,true)
      return {ino:(await stat(db)).ino,audit,entries,answer,chatEvents:conversation.events,
        goalEvents:d.events,used:d.goal.used,source:d.goal.file}
    }
    const initial=await withService(dir,old,version,async call=>{
      const value='林岚'
      chat=(await call({op:'submit',provider:'preview',input:'核对交接情况',
        attachments:[{name:'交接单.md',text:'A17 负责人：'+value}],nonce:'original'})).id
      const d=await until(()=>call(detail(chat)),d=>d.item.state==='done')
      await call({op:'memory_change',id:chat,revision:0,change:{action:'track',
        source:d.events.find(e=>e.kind==='input').seq,subject:'A17 负责人',value,days:7}})
      const {revision}=await call({op:'artifacts',id:chat})
      await call({op:'artifact_change',id:chat,revision,change:{action:'lock',key:'answer',value:true}})
      await writeFile(file,'待交接 A17')
      goal=(await call({op:'goal_create',spec:{target:'持续核对交接记录',criterion:'查重',
        source:'file',file,provider:'offline',period:60,hours:1,budget:5,nonce:'old-goal'}})).id
      await pause(call,1)
      const data=await snapshot(call)
      assert.equal(data.entries[0].value,value)
      assert.ok(data.answer.body)
      return data
    })
    const updated=await withService(dir,current,20,async call=>{
      assert.deepEqual(await snapshot(call),initial)
      await writeFile(file,'A17 已交接，编号 Q-842')
      const d=await call(detail(goal))
      await call({op:'goal_control',id:goal,version:d.goal.version,action:'resume'})
      await pause(call,2)
      const data=await snapshot(call)
      assert.ok(data.audit.count>initial.audit.count)
      assert.match(data.goalEvents.findLast(e=>e.kind==='goal_signal').detail.text,/Q-842/)
      return data
    })
    await withService(dir,old,version,async call=>assert.deepEqual(await snapshot(call),updated))
  })
}
