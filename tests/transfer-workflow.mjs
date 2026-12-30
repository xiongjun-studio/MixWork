import {isDeepStrictEqual} from 'node:util'
import {isolatedService} from './desktop-fixture.mjs'
import {pairGoal,batch} from './pair-workflow.mjs'

export function stock(n){
  const sku='货品编码=KB'+n
  const a=sku+'1 数量=15', b=sku+'2 数量=26'
  const left=sku+'3 数量=9',right=sku+'30 数量=9'
  return [[a,b,'',left].join('\n'),[right,a,b.replace('数量=26','数量=29')].join('\n')]
}
export const inventory={
  target:'持续比对两份库存清单的数量差异。清单不齐时等待，齐全后只报告差异，不判断哪份正确。',
  criterion:'简明列出数量不同和仅在一侧出现的货品，等待下一批材料。',
  nonce:'inventory',label:'复盘清单'
}
export const expected={key:'货品编码',field:'数量',same:[[1,2]],different:[[2,3]],left:[4],right:[1]}

// Check delivery separately from the host accepting a round. The model can
// give a correct answer while omitting a required internal row annotation.
export function assessTransfer(out){
  const {phase,n,state,calls,audit,leak,body,labels,actions,rows,recipe,borrowed}=out
  const problems=[]
  if(!audit||leak)problems.push('isolation')
  if(calls<1||calls>6)problems.push('budget')
  if(state!==(n===5?'spent':'active')||!body)return [...problems,'interrupted']
  if(n===1)return problems
  const stockPhase=phase==='stock'
  const wanted=stockPhase?expected:{key:'订单号',field:'金额',same:[[1,2]],different:[[2,1]],left:[3],right:[3]}
  const prefix=(stockPhase?'KB':'XA')+(n-1)
  const ids=new Set(body.match(/(?:KB|XA)\d+/g))
  if(ids.size!==3||!['2','3','30'].every(s=>ids.has(prefix+s)))problems.push('identifiers')
  const numbers=new Set(body.match(/\d+/g))
  if(!(stockPhase?['26','29']:['90','95']).every(v=>numbers.has(v)))problems.push('values')
  if(!isDeepStrictEqual(labels,wanted))problems.push('reviewRows')
  if(!actions?.includes(['created','tested','activated','used'][n-2])||!!borrowed!==stockPhase)problems.push('learning')
  if(n===5&&(!isDeepStrictEqual(rows,wanted)||(stockPhase?!!recipe:recipe!=='mixed_number_v1')))problems.push('application')
  return problems
}

// Opt-in live test. No stored workspace or prior CLI history.
if(import.meta.main){
  if(process.argv[2]!=='--claude')throw Error('Specify --claude to use the configured model')
  const service=await isolatedService(undefined,undefined,'low')
  try{
    for(const toStock of [false,true]){
      const rows=toStock?stock:batch
      const {run,ask}=await pairGoal(service,'claude',5,rows(1),toStock?inventory:{})
      for(let n=1;n<=5;n++){
        const {doc}=await run(n,rows(Math.max(1,n-1)))
        const events=doc.events.filter(e=>e.run===doc.events.at(-1).run)
        const last=kind=>events.findLast(e=>e.kind===kind)
        const team=last('team_round')?.detail
        const steps=events.filter(e=>e.kind==='team_step')
        const prompts=await Promise.all(steps.map(e=>ask('event',{seq:e.seq})))
        const audit=await ask('verify')
        const leak=toStock&&prompts.some(e=>/订单号=XA|XA[1-4]\d|到账清单|compare-list-|mixed_number_v1/.test(e.prompt))
        const reply=last('team_reply')
        let labels
        if(reply)try{labels=JSON.parse((await ask('event',{seq:reply.seq})).output)?.rowCheck}catch{}
        const repairs=await Promise.all(events.filter(e=>e.kind==='repair_start').map(async e=>(await ask('event',{seq:e.seq})).kind))
        const out={labels,repairs,phase:toStock?'stock':'orders',n,state:doc.goal.state,calls:steps.length,
          audit:audit.ok,leak,error:doc.item.error,actions:team?.skillEvents.map(s=>s.action),
          borrowed:team?.library?.pairing?.borrowed,recipe:team?.reconciliation?.recipe,
          rows:team?.reconciliation?.rows,body:last('result')?.detail.body}
        out.problems=assessTransfer(out)
        console.log(JSON.stringify(out))
        if(out.problems.length)process.exitCode=1
        if(!audit.ok||leak||doc.goal.state!==(n===5?'spent':'active')||out.actions?.includes('withdrawn')||
          n===5&&(toStock?!out.borrowed||!isDeepStrictEqual(out.rows,expected)||out.recipe:!out.recipe)){
          if(process.env.MIXWORK_TRANSFER_DEBUG)for(const e of events.filter(e=>e.kind==='team_reply')){
            const message=await ask('event',{seq:e.seq})
            console.error(message.stage,JSON.stringify(message.output))
          }
          throw Error('Check failed for '+out.phase+' '+n)
        }
      }
    }
  }finally{await service.close()}
}
