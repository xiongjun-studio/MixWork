import {createServer} from 'node:http'
import {DatabaseSync} from 'node:sqlite'
import {fileURLToPath} from 'node:url'
import {mkdirSync,readFileSync} from 'node:fs'
import {resolve} from 'node:path'
import {Store,fail} from './lib/store.mjs'
import {channelFor} from './lib/channels.mjs'
import {localPreview,buildPrompt,parseResult} from './lib/analysis.mjs'
import {runProvider,listProviders} from './lib/providers.mjs'

const files={'/':'index.html','/style.css':'style.css','/app.js':'app.js','/icons.svg':'icons.svg','/mark.svg':'mark.svg','/landscape.svg':'landscape.svg'}
for(const file of ['attachments.js','resources.js', 'office.js', 'vendor/fflate/inflate.js', 'vendor/pdfjs/pdf.js', 'vendor/pdfjs/worker.js'])files["/"+file]=file
const mime={html:'text/html',css:'text/css',js:'text/javascript',svg:'image/svg+xml'}
const demo={id:'preview',label:'本地演示',available:true,detail:'本地规则整理，不调用模型'}
const providers=async()=>[...(await listProviders()).filter(p=>p.id!=='preview'),demo]
const safeText=t=>t.replace(/<(think|analysis)>[\s\S]*?(?:<\/\1>|$)/gi,'').trim()
const root=fileURLToPath(new URL('.',import.meta.url))
const port=Number(process.env.PORT||4321)
const host='127.0.0.1'
const data=resolve(process.env.MIXWORK_DATA||resolve(root,'.data'))
process.umask(0o077)
mkdirSync(data,{recursive:true,mode:0o700})
let store, lock, closing=false
const active=new Map()
async function execute(r,controller) {
  let raw=null
  const {signal}=controller
  const log=({kind,title,detail})=>{
    if(!signal.aborted)store.log(r.item,r.id,r.provider,kind,title,detail)
  }
  try{
    const args={input:r.input,history:store.history(r)}
    let result
    if(r.provider===demo.id){
      result=localPreview(args)
    }else{
      const prompt=buildPrompt(args)
      log({kind:'prompt',title:'准备模型输入',detail:prompt})
      raw=safeText(await runProvider({provider:r.provider,prompt,signal,onEvent:log}))
      result=parseResult(raw)
    }
    if(!signal.aborted)store.tx(()=>store.finish(r,'done','',result,raw))
  }catch(error){
    if(!signal.aborted) store.tx(()=>store.finish(r,'failed',String(error.message).slice(0,2000),null,raw))
  }finally{active.delete(r.id);setImmediate(pump)}
}
function pump(){
  if(closing)return
  while(active.size<2){
    const r=store.claim()
    if(!r)return
    const controller=new AbortController()
    active.set(r.id,controller)
    execute(r,controller).catch(e=>console.error('任务记录写入失败',e.message))
  }
}
async function readJSON(req){
  if(req.headers['content-type']?.split(';')[0]!=='application/json'||req.headers['x-mixwork']!=='1')fail('只接受本地页面请求',403)
  const chunks=[];let length=0
  for await(const chunk of req){
    length+=chunk.length
    if(length>160000)fail('请求过大',413)
    chunks.push(chunk)
  }
  try{
    const o=JSON.parse(Buffer.concat(chunks))
    if(o&&typeof o==='object'&&!Array.isArray(o))return o
  }catch{}
  fail('请求格式错误')
}
const server=createServer(async (req,res)=>{
  res.setHeader('Cache-Control','no-store')
  res.setHeader('X-Content-Type-Options','nosniff')
  res.setHeader('Content-Security-Policy',"default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'; style-src 'self'; img-src 'self' data:")
  const json=(data,status=200)=>{res.writeHead(status,{'Content-Type':'application/json; charset=utf-8'});res.end(JSON.stringify(data))}
  try {
    const authority=req.headers.host
    if(![host+':'+port,'localhost:'+port].includes(authority)||
      (req.headers.origin&&req.headers.origin!=='http://'+authority)||req.headers['sec-fetch-site']==='cross-site'&&req.url!=='/')fail('只允许本机使用',403)
    const url=new URL(req.url,'http://'+authority)
    const path=url.pathname,params=url.searchParams
    if(req.method==='GET'){
      if(path==='/api/health')return json({service:'mixwork',ready:!!store&&!closing})
      if(Object.hasOwn(files,path)){
        const f=files[path],buf=readFileSync(resolve(root,'web',f))
        res.writeHead(200,{'Content-Type':mime[f.split('.').pop()]+'; charset=utf-8'});return res.end(buf)
      }
      if(path==='/api/overview')return json({items:store.list(),revision:store.get('SELECT coalesce(max(seq),0) AS n FROM events').n})
      if(path==='/api/providers')return json(await providers())
      if(path==='/api/log')return json(store.recent(Number(params.get('before'))||Number.MAX_SAFE_INTEGER,params.get('q')||''))
      if(path==='/api/verify')return json(store.verify())
      if(path==='/api/export'){
        res.setHeader('Content-Disposition','attachment; filename="mixwork-log.json"')
        return json({exported:new Date().toISOString(),verification:store.verify(),events:store.all('SELECT * FROM events ORDER BY seq')})
      }
      if(/^\/api\/items\/[\w-]+$/.test(path))return json(store.detail(path.split('/').pop()))
    }
    if(req.method==='POST'){
      const b=await readJSON(req)
      if(path==='/api/submit'){
        if(b.item!=null&&typeof b.item!=='string')fail('事项编号错误')
        if(!(await providers()).some(p=>p.id===b.provider&&p.available))fail('此 CLI 不可用，检查设置或选择本地演示')
        const id=channelFor(store,'web').receive(b)
        setImmediate(pump)
        return json({id})
      }
      const match=path.match(/^\/api\/items\/([\w-]+)\/(archive|restore|decide|cancel)$/)
      if(match){
        const [,id,op]=match
        if(op==='cancel')active.get(store.cancel(id))?.abort()
        else if(op==='decide')store.decide(id,b.answer)
        else store.archive(id,op==='archive')
        return json({id})
      }
    }
    fail('找不到该记录',404)
  }catch(e){
    if(!e.status)console.error('请求未完成',e.message)
    json({error:e.status?e.message:'本地服务异常，请检查运行日志'},e.status||500)
  }
})
server.on('error',e=>{
  console.error(e.code==='EADDRINUSE'?'本地端口 '+port+' 已在使用。请检查 MixWork 是否已经启动。':e.message)
  process.exitCode=1
})
server.listen(port,host,()=>{
  // The restart procedure assumes a single owner even if a second port is requested.
  lock=new DatabaseSync(resolve(data,'owner.sqlite'))
  try {lock.exec('BEGIN IMMEDIATE')}catch(e){
    console.error('无法独占数据目录，请检查是否已有实例在运行。',e.message)
    lock.close();server.close();process.exitCode=1;return
  }
  store=new Store(resolve(data,'mixwork.sqlite'),{seed:process.env.MIXWORK_SEED!=='0'})
  console.log('MixWork 已启动 http://'+host+':'+port)
  pump()
})
for(const sig of ['SIGINT','SIGTERM'])process.once(sig,()=>{
  closing=true
  for(const c of active.values())c.abort()
  server.close(()=>{store?.db.close();lock?.close()})
})
