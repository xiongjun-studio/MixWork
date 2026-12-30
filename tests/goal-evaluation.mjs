// No online calls on import or in CI. Only an explicit --claude selects the installed CLI.
import {readFile,writeFile} from 'node:fs/promises'
import {join} from 'node:path'
import {setTimeout as wait} from 'node:timers/promises'
import {isolatedService} from './desktop-fixture.mjs'

export const scenarios=JSON.parse(await readFile(new URL('./fixtures/goal-evaluation.json',import.meta.url)))
export const holdout=JSON.parse(await readFile(new URL('./fixtures/goal-holdout.json',import.meta.url)))
export function grade(example,doc,audit){
  const {id,expect,rows}=example
  const {events,goal}=doc
  const of=kind=>events.filter(e=>e.kind===kind)
  const last=kind=>of(kind).at(-1)?.detail
  const answer=last('result'),review=last('goal_outcome')?.review
  const body=answer?.body||''
  const calls=of('team_step').length
  const approved=review?.accept===true&&review.proof?.trim()&&body.includes(review.proof)
  // A one-round authorization is exhausted on wait. Neither exhaustion alone
  // nor a missing reply counts as a deliberate wait.
  const route=goal.state==='failed'?'failed':
    goal.state==='done'&&review?.outcome==='complete'&&!answer?.question?'complete':
    goal.state==='decision'&&answer?.question?.trim()?'decision':
    goal.state==='spent'&&review?.outcome==='wait'&&!answer?.question?'wait':'unknown'
  const problems=[]
  if(!audit.ok)problems.push('audit')
  if(goal.used!==1||goal.budget!==1||goal.channelCount!==1||goal.source!=='file'||
    of('channel_change').length||last('goal_signal')?.sample!==rows.join('\n'))problems.push('scope')
  if(!approved||of('result').length!==1||of('team_round').length!==1)problems.push('review')
  if(route!==expect.route)problems.push('route')
  if(expect.lines.some(n=>!rows[n-1]||!body.includes(rows[n-1])))problems.push('citation')
  const visible=[answer?.title,answer?.summary,body,answer?.question,...(answer?.options||[])].join('\n')
  const codes=new Set(visible.match(/[a-z0-9]+(?:[-_][a-z0-9]+)*/gi))
  if(expect.exclude?.some(code=>codes.has(code)))problems.push('excluded')
  if(expect.terms?.some(group=>!group.some(term=>body.replaceAll(/\s/g,'').includes(term))))problems.push('terms')
  if(expect.options){
    const choices=answer?.options||[]
    const [a,b]=expect.options
    if(choices.length!==2||!choices.some((v,i)=>v.includes(a)&&choices[1-i].includes(b)))problems.push('choices')
  }
  const operations=of('decision').length+of('goal_note').length+of('goal_control').length
  if(operations)problems.push('intervention')
  return {id,expected:expect.route,route,calls,operations,passed:!problems.length,problems,
    wrongCompletion:goal.state==='done'&&!!problems.length,
    unnecessaryDecision:goal.state==='decision'&&expect.route!=='decision',
    error:last('goal_outcome')?.failure?.kind||null,
    ...(route==='failed'?{message:doc.item.error,stage:of('team_step').at(-1)?.title}:{})}
}

export async function runScenario(example,{fixture,effort,online=false}={}){
  if(!online&&!fixture)throw Error('Missing offline fixture')
  const {dir,client,close}=await isolatedService(fixture,undefined,effort)
  try{
    const {target,criterion,rows}=example
    const file=join(dir,'sheet.txt')
    await writeFile(file,rows.join('\n'))
    const {id}=await client.invoke({op:'goal_create',spec:{target,criterion,file,source:'file',period:60,
      hours:1,budget:1,provider:online?'claude':'fixture',nonce:example.id}})
    const until=Date.now()+(online?900000:15000)
    while(Date.now()<until){
      const d=await client.invoke({op:'detail',id})
      if(d.goal.used>=1&&d.goal.state!=='running'){
        const audit=await client.invoke({op:'verify'})
        return {score:grade(example,d,audit),team:d.events.findLast(e=>e.kind==='team_round')?.detail,
          answer:d.events.findLast(e=>e.kind==='result')?.detail}
      }
      await wait(online?500:30)
    }
    throw Error('Evaluation timed out')
  }finally{await close()}
}

if(import.meta.main){
  const [flag,target='all',option,...extra]=process.argv.slice(2)
  const cases=target==='all'?scenarios:target==='holdout'?holdout:[...scenarios,...holdout].filter(s=>s.id===target)
  if(flag!=='--claude'||!cases.length||extra.length||(option&&option!=='--low')){
    throw Error('Use node tests/goal-evaluation.mjs --claude [all|holdout|case ID] [--low] to run the configured model.')
  }
  for(const item of cases){
    const {score,answer}=await runScenario(item,{online:true,effort:option?'low':undefined})
    console.log(JSON.stringify({score,answer}))
    if(!score.passed)process.exitCode=1
  }
}
