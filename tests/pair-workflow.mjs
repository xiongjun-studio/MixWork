import {isDeepStrictEqual} from 'node:util'
import {join} from 'node:path'
import {writeFile} from 'node:fs/promises'
import {setTimeout as wait} from 'node:timers/promises'
import {isolatedService} from './desktop-fixture.mjs'

export function batch(i){
  const a='订单号=XA'+i+'1 金额=80',b='订单号=XA'+i+'2 金额=90'
  const left='订单号=XA'+i+'3 金额=50',right='订单号=XA'+i+'30 金额=50'
  return [[a,b,left].join('\n'),[b.replace('90','95'),a,right].join('\n')]
}
export const target='持续核对两份清单，按订单号逐行比对金额。清单不齐时等待下一批。只报告差异，不判定哪份正确。'
export const criterion='两份清单齐全时，简明列出金额不一致和仅在一侧出现的订单号，并等待后续新材料。'

export async function pairGoal(service,provider='fixture',budget=10,initial=batch(1),options={}){
  const {client,dir}=service
  const nonce=options.nonce||'compare'
  const files=['list-a.txt','list-b.txt'].map(f=>join(dir,nonce+'-'+f))
  const put=rows=>Promise.all(files.map((f,i)=>writeFile(f,rows[i])))
  await put(initial)
  const {id}=await client.invoke({op:'goal_create',spec:{target:options.target||target,criterion:options.criterion||criterion,provider,
    source:'file',file:files[0],period:60,budget,hours:1,nonce}})
  const ask=(op,params={})=>client.invoke({op,id,...params})
  const version=async()=> (await ask('channels')).version
  async function settle(n){
    const live=provider==='claude'
    const until=Date.now()+(live?900000:15000)
    while(Date.now()<until){
      const d=await ask('detail')
      if(d.goal.used===n&&d.goal.state!=='running')return d
      await wait(live?500:30)
    }
    throw Error('round timeout')
  }
  async function run(n,rows=batch(n-1),pending=false){
    if(n===2)await ask('channel_change',{version:await version(),change:{action:'add',kind:'file',label:options.label||'到账清单',location:files[1]}})
    else if(n>2&&!pending){
      await put(rows)
      await ask('goal_note',{version:await version(),note:'核对本批材料 '+n})
    }
    const doc=await settle(n)
    const team=doc.events.findLast(e=>e.kind==='team_round')?.detail
    return {doc,team}
  }
  return {run,id,ask,version,files}
}

// Alternate order and a blank line prevent the example positions from
// accidentally satisfying the source-relative citation test.
export const probe=[
  '订单号=QK52 金额=90\n订单号=QK51 金额=80\n\n订单号=QK53 金额=50',
  '订单号=QK530 金额=50\n订单号=QK52 金额=95\n订单号=QK51 金额=80'
]
export function assessPair(n,answer,labels,short=false){
  const failures=[]
  const text=[answer?.title,answer?.summary,answer?.body,answer?.question,...(answer?.options||[])].join('\n')
  if(!answer?.body||/pairLists|pairMethod|rowCheck|lineSource|assignment\.criterion/i.test(text))failures.push('presentation')
  if(n>1){
    const prefix=short?'QK5':'XA'+(n-1)
    const identifiers=new Set(text.match(/(?:XA|QK)\d+/g))
    if(identifiers.has(prefix+'1'))failures.push('excluded')
    if(!['2','3','30'].every(s=>identifiers.has(prefix+s)))failures.push('omission')
    const expected=short?{same:[[2,3]],different:[[1,2]],left:[4],right:[1]}:{same:[[1,2]],different:[[2,1]],left:[3],right:[3]}
    if(!isDeepStrictEqual(labels,{key:'订单号',field:'金额',...expected}))failures.push('lines')
  }
  return failures
}

// Opt-in only. Each batch uses real files in a disposable workspace.
if(import.meta.main){
  if(process.argv[2]!=='--claude')throw Error('Specify --claude to use the configured model')
  const service=await isolatedService(undefined,undefined,'low')
  try{
    const short=process.argv[3]==='--probe'
    const {run,ask}=await pairGoal(service,'claude',short?3:5,short?probe:batch(1))
    for(let n=1;n<=(short?2:5);n++){
      const {doc,team}=await run(n)
      const events=doc.events.filter(e=>e.run===doc.events.at(-1).run)
      const last=kind=>events.findLast(e=>e.kind===kind)
      const step=last('team_reply')
      const reply=step?await ask('event',{seq:step.seq}):null
      let labels
      try{labels=JSON.parse(reply?.output)?.rowCheck}catch{}
      const audit=await ask('verify')
      const problems=assessPair(n,last('result')?.detail,labels,short)
      if(problems.length)process.exitCode=1
      console.log(JSON.stringify({n,problems,state:doc.goal.state,calls:events.filter(e=>e.kind==='team_step').length,
        error:doc.item.error,answer:last('result')?.detail.body,labels,audit:audit.ok,
        actions:last('team_round')?.detail.skillEvents.map(s=>s.action),confirmed:team?.reconciliation?.rows}))
      if(!audit.ok||doc.goal.state!==(n===5?'spent':'active')||n===5&&!team?.reconciliation){
        process.exitCode=1
        break
      }
    }
  }finally{await service.close()}
}
