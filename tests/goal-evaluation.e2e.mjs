import {test} from 'node:test'
import assert from 'node:assert/strict'
import {readFile} from 'node:fs/promises'
import {runScenario,scenarios,holdout} from './goal-evaluation.mjs'

// Replay answers from the isolated online runs, never scores or gold labels.
// The CLI only sees the next recorded answer for the requested stage.
const replies=JSON.parse(await readFile(new URL('./fixtures/goal-replies.json',import.meta.url)))
function replay(stages){
  return `const fs=require('node:fs')
const data=JSON.parse(fs.readFileSync(0,'utf8').trim().split('\\n').at(-1))
const rows=${JSON.stringify(stages)}
const count=fs.existsSync(process.argv[2])?Number(fs.readFileSync(process.argv[2],'utf8')):0
if(data.stage!==rows[count]?.stage)throw Error('unexpected replay stage')
fs.writeFileSync(process.argv[2],String(count+1))
console.log(rows[count].output)`
}
const opts={timeout:30000,skip:process.platform==='win32'}
for(const example of scenarios){
  test('真实 CLI 输出离线回放 · '+example.id,opts,async()=>{
    const stages=replies[example.id]
    const {score,team}=await runScenario(example,{fixture:replay(stages)})
    assert.equal(score.passed,true,JSON.stringify(score))
    assert.equal(score.calls,stages.length)
    assert.equal(score.operations,0)
    assert.equal(team.check.accept,true)
    if(example.id==='dispatch'){
      const [skill]=team.skillEvents
      assert.deepEqual(skill.refinedFrom,{all:['未签收'],except:['已签收']})
      assert.deepEqual(skill.rule,{field:'状态',all:['未签收'],except:[]})
      assert.equal(skill.passed,0)
      assert.equal(team.reports[0].skillResult,undefined)
    }
  })
}

test('即使模型复核通过，独立评分仍会识别错误完成、漏引证据和多余裁决',opts,async()=>{
  const bank=scenarios.find(t=>t.id==='bank')
  const wrong=structuredClone(replies.bank)
  const review=wrong.at(-1)
  review.output=JSON.stringify({...JSON.parse(review.output),outcome:'complete',next:''})
  const {score}=await runScenario(bank,{fixture:replay(wrong)})
  assert.equal(score.wrongCompletion,true)
  assert.equal(score.passed,false)
  const unneeded=await runScenario(bank,{fixture:replay(replies.rota)})
  assert.equal(unneeded.score.unnecessaryDecision,true)
  assert.ok(unneeded.score.problems.includes('citation'))
  assert.equal(unneeded.score.passed,false)
})

test('答复主体正确，摘要仍提及用户排除的相似编号时应判为不通过',opts,async()=>{
  const key=holdout.find(test=>test.id==='handover')
  const body=[key.rows[0],key.rows[2],'记录冲突，需等待更正记录。'].join('\n')
  const mock=[
    {stage:'plan',output:JSON.stringify({issue:'核实签收',criterion:'说明不能确认',members:[],reason:'核对原文',
      answer:{title:'交接核对',summary:'另排除了 OT-46',body,question:'',options:[]}})},
    {stage:'review',output:JSON.stringify({accept:true,reason:'已核实',useful:[],proofId:'P1',outcome:'wait',next:''})}
  ]
  const {score}=await runScenario(key,{fixture:replay(mock)})
  assert.deepEqual(score.problems,['excluded'])
})
