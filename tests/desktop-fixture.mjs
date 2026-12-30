// Run on macOS after cargo build --bin mixwork --example test_provider. The browser substitutes only Tauri's JS bridge.
// The local service, queue, SQLite database and CLI process are real and isolated.
import {spawn} from 'node:child_process'
import {once} from 'node:events'
import {mkdtemp,readFile,writeFile,rm} from 'node:fs/promises'
import {createRequire} from 'node:module'
import {createConnection} from 'node:net'
import {homedir,tmpdir} from 'node:os'
import {join,resolve} from 'node:path'
import {setTimeout as wait} from 'node:timers/promises'

const require=createRequire(import.meta.url)
function playwright(){
  try{return require('playwright')}
  catch(e){
    if(e.code!=='MODULE_NOT_FOUND')throw e
    return require(join(homedir(),'.cache/codex-runtimes/codex-primary-runtime/dependencies/node/node_modules/playwright'))
  }
}
async function launch(dir,fixture,review,effort){
  const config=join(dir,'providers.json')
  const script=join(dir,'offline.cjs')
  await writeFile(script,fixture||`
    const fs=require('node:fs')
    fs.readFileSync(0,'utf8')
    fs.appendFileSync(process.argv[2],'call\\n')
    console.error('unauthorized 401')
    process.exitCode=1`)
  const providers=[{id:'fixture',label:'测试分析器',command:process.execPath,args:[script,join(dir,'calls')]}]
  providers.push({id:'offline',label:'离线测试服务',command:resolve(process.env.MIXWORK_TEST_PROVIDER||'src-tauri/target/debug/examples/test_provider'),args:[]})
  if(review){
    const checker=join(dir,'review.cjs')
    await writeFile(checker,review)
    providers.push({id:'second',label:'独立复核器',command:process.execPath,args:[checker,join(dir,'checks')]})
  }
  await writeFile(config,JSON.stringify(providers))
  const env=Object.fromEntries(Object.entries(process.env).filter(([k])=>!k.startsWith('MIXWORK_')))
  if(effort)env.MIXWORK_CLAUDE_EFFORT=effort
  const child=spawn(resolve(process.env.MIXWORK_TEST_BINARY||'src-tauri/target/debug/mixwork'),['--mixwork-service'],
    {env:{...env,MIXWORK_DATA:dir,MIXWORK_DESKTOP_DOWNLOADS:dir,MIXWORK_SEED:'0',MIXWORK_PROVIDERS_FILE:config},stdio:'inherit'})
  return child
}
async function connect(dir){
  const endpoint=join(dir,'desktop-ipc-v20.json')
  for(let i=0;i<200;i++){
    try{
      const {path,key}=JSON.parse(await readFile(endpoint,'utf8'))
      const send=request=>{
        const socket=createConnection(path)
        socket.write(JSON.stringify({key,request})+'\n')
        return socket
      }
      const sub=send(null)
      await once(sub,'data')
      return {sub,async invoke(request){
        let out=''
        const socket=send(request)
        socket.setEncoding('utf8')
        for await(const chunk of socket)out+=chunk
        const {Ok,Err}=JSON.parse(out)
        if(Err)throw Error(Err)
        return Ok
      }}
    }catch(e){if(e.code!=='ENOENT')throw e}
    await wait(25)
  }
  throw Error('Service did not start')
}
export async function isolatedService(fixture,review,effort){
  const dir=await mkdtemp(join(tmpdir(),'mw-desktop-'))
  let client,child,closed
  async function close(){
    client?.sub.destroy()
    if(child?.exitCode===null)child.kill()
    await closed
    await rm(dir,{recursive:true,force:true})
  }
  try{
    child=await launch(dir,fixture,review,effort)
    closed=once(child,'close')
    client=await connect(dir)
    client.sub.resume()
    return {dir,client,close}
  }catch(e){
    await close()
    throw e
  }
}
export async function desktop(t,fixture,review,locationBridge,{emptyServices=false}={}){
  const {dir,client,close}=await isolatedService(fixture,review)
  let browser
  t.after(async()=>{
    try{await browser?.close()}finally{await close()}
  })
  browser=await playwright().chromium.launch({channel:'chrome',headless:true})
  const page=await browser.newPage({viewport:{width:1320,height:916},locale:'zh-CN'})
  page.setDefaultTimeout(8000)
  const errors=[]
  page.on('pageerror',e=>errors.push(e.message))
  await page.route('**/*',route=>{
    const name=new URL(route.request().url()).pathname.slice(1)||'index.html'
    if(!['index.html','app.js','style.css','icons.svg','mark.svg','landscape.svg','attachments.js','resources.js', 'office.js', 'vendor/fflate/inflate.js', 'vendor/pdfjs/pdf.js', 'vendor/pdfjs/worker.js'].includes(name))return route.abort()
    return route.fulfill({path:resolve('web',name)})
  })
  await page.exposeFunction('bridge',request=>{
    if(emptyServices&&request.op==='providers')return []
    return client.invoke(request)
  })
  await page.exposeFunction('locationBridge',(name,args)=>locationBridge?.(name,args,dir)??(name==='location_status'?{home:dir,active:dir,epoch:0}:null))
  await page.addInitScript(()=>{
    // Do not implicitly use a paid service installed on the test machine.
    if(localStorage.getItem('mixwork-model')===null)localStorage.setItem('mixwork-model','offline')
    window.__TAURI__={
      core:{invoke:(name,args)=>name==='workspace'?window.bridge(args.request):name.startsWith('location_')?window.locationBridge(name,args):Promise.resolve()},
      event:{listen:async(_,cb)=>{window.emitChange=cb;return ()=>{}}}
    }
  })
  client.sub.on('data',()=>page.evaluate(()=>window.emitChange?.()).catch(()=>{}))
  await page.goto('http://mixwork.test/')
  const action=name=>page.locator('[data-act="'+name+'"]').first().click()
  return {dir,page,action,client,errors}
}
