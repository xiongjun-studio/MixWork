import {DatabaseSync} from 'node:sqlite'
import {randomUUID,createHash} from 'node:crypto'
import {existsSync,readFileSync,statSync} from 'node:fs'

const digest = value => createHash('sha256').update(JSON.stringify(value)).digest('hex')
const json = JSON.stringify
export function fail(message,status=400) { throw Object.assign(new Error(message),{status}) }
const docs = [
  ['MixWork.md','产品持续演进框架','让 AI 从原始想法出发，自主评估、交付并验证结果。','orbit'],
  ['MixWork-Agents.md','Agent 群体的自组织与协作','多个长期成员共同决策，按议题选择负责人，动态装配工具与技能。','network'],
  ['MixWork-Origin.md','长期任务与 Agent 的生命周期','从一句想法开始，按工作需要创建、保留或释放成员。','sprout'],
  ['MixWork-Runtime.md','基础运行层与故障恢复','当所有 Agent 退出后，如何继续感知变化、唤醒任务并恢复运行？','layers']
]
export class Store {
  constructor(file, {seed=true}={}) {
    this.db = new DatabaseSync(file)
    this.db.exec(`PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=3000; PRAGMA synchronous=FULL;
      CREATE TABLE IF NOT EXISTS items (
        id TEXT PRIMARY KEY, title TEXT, summary TEXT, state TEXT, icon TEXT, channel TEXT, archived INTEGER DEFAULT 0,
        created INTEGER, updated INTEGER, question TEXT DEFAULT '', options TEXT DEFAULT '[]', error TEXT DEFAULT ''
      );
      CREATE TABLE IF NOT EXISTS runs (
        id TEXT PRIMARY KEY, item TEXT REFERENCES items(id), provider TEXT, input TEXT, created INTEGER, status TEXT, ended INTEGER
      );
      CREATE TABLE IF NOT EXISTS events (
        seq INTEGER PRIMARY KEY, item TEXT REFERENCES items(id), run TEXT, at INTEGER, actor TEXT, kind TEXT, title TEXT, detail TEXT, prev TEXT, hash TEXT
      );
      CREATE INDEX IF NOT EXISTS event_item ON events(item,seq);
      CREATE TABLE IF NOT EXISTS requests (channel TEXT, nonce TEXT, digest TEXT, item TEXT, PRIMARY KEY(channel,nonce));
      CREATE TRIGGER IF NOT EXISTS no_update BEFORE UPDATE ON events BEGIN SELECT RAISE(ABORT,'append only'); END;
      CREATE TRIGGER IF NOT EXISTS no_delete BEFORE DELETE ON events BEGIN SELECT RAISE(ABORT,'append only'); END;`)
    this.tx(()=>{
      if(seed && !this.get('SELECT 1 FROM items LIMIT 1')) this.seed()
      for(const r of this.all("SELECT * FROM runs WHERE status='running'")){
        this.finish(r,'failed','上次服务中断，无法确认上轮是否已完成。请查看记录后决定是否重新分析。')
      }
    })
  }
  all(sql,...args){return this.db.prepare(sql).all(...args)}
  get(sql,...args){return this.db.prepare(sql).get(...args)}
  run(sql,...args){return this.db.prepare(sql).run(...args)}
  tx(f){
    this.db.exec('BEGIN IMMEDIATE')
    try{const result=f();this.db.exec('COMMIT');return result}
    catch(e){this.db.exec('ROLLBACK');throw e}
  }
  seed(){
    docs.forEach(([name,title,summary,icon],index)=>{
      const file=new URL('../'+name,import.meta.url)
      if(!existsSync(file))return
      const text=readFileSync(file,'utf8')
      const time=Math.floor(statSync(file).birthtimeMs)
      const id='design-'+(index+1)
      this.run('INSERT INTO items(id,title,summary,state,icon,channel,created,updated) VALUES (?,?,?,?,?,?,?,?)',id,title,summary,'draft',icon,'project',time,time)
      this.log(id,null,'项目文档','source','导入设计草案 v0.'+(index+1),{file:name,text,version:'v0.'+(index+1)})
    })
  }
  log(item,run,actor,kind,title,detail=''){
    const prev=this.get('SELECT hash FROM events ORDER BY seq DESC LIMIT 1')?.hash||''
    const entry=[item,run,Date.now(),actor,kind,title,json(detail),prev]
    this.run('INSERT INTO events(item,run,at,actor,kind,title,detail,prev,hash) VALUES(?,?,?,?,?,?,?,?,?)',...entry,digest(entry))
  }
  verify(){
    let prev='',count=0
    for(const e of this.db.prepare('SELECT * FROM events ORDER BY seq').iterate()){
      if(e.prev!==prev||e.hash!==digest([e.item,e.run,e.at,e.actor,e.kind,e.title,e.detail,e.prev]))return {ok:false,count,broken:e.seq}
      prev=e.hash;count++
    }
    return {ok:true,count,head:prev}
  }
  list(){return this.all('SELECT * FROM items ORDER BY updated DESC,rowid DESC').map(i=>({...i,options:JSON.parse(i.options)}))}
  item(id){
    const i=this.get('SELECT * FROM items WHERE id=?',id)
    if(!i)fail('事项不存在',404)
    return {...i,options:JSON.parse(i.options)}
  }
  detail(id){
    return {item:this.item(id),runs:this.all('SELECT * FROM runs WHERE item=? ORDER BY rowid',id),
      events:this.all('SELECT * FROM events WHERE item=? ORDER BY seq',id).map(e=>({...e,detail:JSON.parse(e.detail)}))}
  }
  recent(before,query){
    return this.all(`SELECT e.seq,e.item,e.run,e.at,e.actor,e.kind,e.title,e.hash,i.title AS itemTitle
      FROM events e JOIN items i ON i.id=e.item WHERE e.seq<? AND
      instr(lower(e.title||e.actor||i.title||e.kind||coalesce(e.run,'')||e.item||e.hash||e.detail),lower(?))>0
      ORDER BY e.seq DESC LIMIT 80`,before,query)
  }
  // Adapters must authenticate incoming messages before calling this method.
  submit({item=null,input,provider,nonce,attachments=[]},channel='web'){
    if(typeof input!=='string'||!input.trim()||input.length>20000)fail('请输入 1 至 20000 字的内容')
    if(typeof nonce!=='string'||!nonce||nonce.length>160)fail('缺少有效的请求编号')
    if(!Array.isArray(attachments)||attachments.length>8)fail('每条消息最多 8 个附件')
    const ranges={messageEnd:input.length,files:[]}
    for(const entry of attachments){
      const {name,text}=entry||{}
      if(typeof name!=='string'||!name.trim()||name.length>255||/[/\\\p{Cc}\u2028-\u202e\u2066-\u2069]/u.test(name))fail('附件名称无效')
      if(typeof text!=='string'||!text.trim()||text.includes('\0'))fail('附件没有可用文字')
      input+='\n\n【参考文件：'+name+'】\n'
      const start=input.length
      input+=text
      ranges.files.push({name,start,end:input.length})
    }
    if(input.length>20000)fail('消息与附件合计不能超过 20000 字')
    const hash=digest([item,attachments.length?[input,ranges]:input,provider])
    return this.tx(()=>{
      const known=this.get('SELECT * FROM requests WHERE channel=? AND nonce=?',channel,nonce)
      if(known){
        if(known.digest!==hash)fail('此请求编号已被使用',409)
        return known.item
      }
      const now=Date.now(),rid=randomUUID()
      if(item){
        const i=this.idle(item)
        if(i.state==='decision')fail('请先处理当前裁决，或将你的意见作为裁决提交。',409)
        this.run("UPDATE items SET updated=?,state='queued',error='' WHERE id=?",now,item)
      }else{
        item=randomUUID()
        this.run('INSERT INTO items(id,title,summary,state,icon,channel,created,updated) VALUES(?,?,?,?,?,?,?,?)',item,input.trim().slice(0,36),'等待分析','queued','idea',channel,now,now)
      }
      this.run('INSERT INTO requests VALUES(?,?,?,?)',channel,nonce,hash,item)
      this.run('INSERT INTO runs VALUES(?,?,?,?,?,?,NULL)',rid,item,provider,input,now,'queued')
      this.log(item,rid,'我','input','提交想法',{text:input,channel,nonce,...(attachments.length?{attachments:ranges}:{})})
      this.log(item,rid,'运行层','queued','已加入分析队列',{provider})
      return item
    })
  }
  idle(id){
    const i=this.item(id)
    if(i.archived)fail('请先恢复已归档的事项',409)
    if(['running','queued'].includes(i.state))fail('当前事项正在分析',409)
    return i
  }
  archive(id,archived){
    this.tx(()=>{
      const i=this.item(id)
      if(Boolean(i.archived)===archived)return
      if(archived)this.idle(id)
      this.run('UPDATE items SET archived=?,updated=? WHERE id=?',+archived,Date.now(),id)
      this.log(id,null,'我',archived?'archive':'restore',archived?'归档事项':'恢复事项')
    })
  }
  decide(id,answer){
    if(typeof answer!=='string'||!answer.trim()||answer.length>4000)fail('请填写裁决意见')
    this.tx(()=>{
      const i=this.idle(id)
      if(i.state!=='decision')fail('当前没有待裁决事项',409)
      this.log(id,null,'我','decision','记录本次裁决',{question:i.question,answer})
      this.run("UPDATE items SET state='done',summary=?,updated=?,question='',options='[]' WHERE id=?",('已裁决 · '+answer).slice(0,140),Date.now(),id)
    })
  }
  claim(){
    return this.tx(()=>{
      const r=this.get("SELECT * FROM runs WHERE status='queued' ORDER BY rowid LIMIT 1")
      if(!r)return
      this.run("UPDATE runs SET status='running' WHERE id=?",r.id)
      this.run("UPDATE items SET state='running',updated=? WHERE id=?",Date.now(),r.item)
      this.log(r.item,r.id,'运行层','start','开始分析',{provider:r.provider})
      return {...r,status:'running'}
    })
  }
  history(r){
    // A cancelled or failed submission is auditable but must not become a future instruction.
    const e=this.all(`SELECT e.kind,e.detail FROM events e LEFT JOIN runs r ON r.id=e.run
      WHERE e.item=? AND (e.run IS NULL OR (e.run!=? AND r.status='done'))
      AND e.kind IN ('input','result','decision','source') ORDER BY e.seq`,r.item,r.id)
    return e.map(({kind,detail})=>{
      const d=JSON.parse(detail)
      if(kind==='decision')return {role:'user',text:'针对「'+d.question+'」，我本次的决定是「'+d.answer+'」。'}
      return {role:kind==='input'?'user':'assistant',text:d.text||d.body}
    })
  }
  finish(r,status,message='',result=null,raw=null){
    if(!this.run("UPDATE runs SET status=?,ended=? WHERE id=? AND status IN ('running','queued')",status,Date.now(),r.id).changes)return
    if(raw!==null)this.log(r.item,r.id,r.provider,'output','模型原始输出',raw)
    if(result){
      const state=result.question?'decision':'done'
      this.run('UPDATE items SET title=?,summary=?,state=?,question=?,options=?,updated=? WHERE id=?',result.title,result.summary,state,result.question,json(result.options),Date.now(),r.item)
      this.log(r.item,r.id,r.provider,'result',result.question?'分析完成，等待裁决':'分析完成',result)
    }else{
      this.run('UPDATE items SET state=?,updated=?,error=? WHERE id=?',status,Date.now(),message,r.item)
      this.log(r.item,r.id,'运行层',status,status==='cancelled'?'取消分析':'分析中断',message)
    }
  }
  cancel(id){
    return this.tx(()=>{
      const r=this.get("SELECT * FROM runs WHERE item=? AND status IN ('queued','running')",id)
      if(!r)fail('没有可取消的分析',409)
      this.log(id,r.id,'我','stop','请求停止分析')
      this.finish(r,'cancelled','本轮已取消，已有记录继续保留。')
      return r.id
    })
  }
}
