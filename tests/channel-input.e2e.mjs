import {test} from 'node:test'
import assert from 'node:assert/strict'
import {resolve} from 'node:path'
import {spawn} from 'node:child_process'
import {once} from 'node:events'
import {setTimeout as pause} from 'node:timers/promises'
import {desktop} from './desktop-fixture.mjs'

test('local input command accepts only scoped snapshots and returns a stable receipt',{skip:process.platform==='win32',timeout:30000},async t=>{
  const {client,dir}=await desktop(t)
  const {id}=await client.invoke({op:'goal_create',spec:{target:'统计未签收记录',criterion:'查重',source:'manual',file:'',provider:'offline',period:60,hours:1,budget:5,nonce:'inbox'}})
  const current=()=>client.invoke({op:'channels',id})
  async function settled(rounds){
    for(let i=0;i<240;i++){
      const state=await current()
      if(state.state==='active'&&state.used===rounds)return state
      await pause(25)
    }
    assert.fail('未完成预期轮次')
  }
  const goal=await settled(1)
  const data=await client.invoke({op:'channel_change',id,version:goal.version,change:{action:'add',kind:'inbox',label:'值班回执',location:''}})
  const {key,revision}=data.channels[0]
  // The JS bridge must keep servicing change notifications and pending IPC
  // connections while the external process is waiting for its receipt.
  const send=async body=>{
    const child=spawn(resolve(process.env.MIXWORK_TEST_BINARY||'src-tauri/target/debug/mixwork'),['--mixwork-input'],{
      env:{...process.env,MIXWORK_DATA:dir},timeout:5000})
    let stdout='',stderr=''
    child.stdout.setEncoding('utf8').on('data',chunk=>{stdout+=chunk})
    child.stderr.setEncoding('utf8').on('data',chunk=>{stderr+=chunk})
    const done=once(child,'close')
    child.stdin.end(JSON.stringify(body))
    const [status,signal]=await done
    assert.equal(signal,null,'delivery terminated before acknowledgement: '+stderr)
    return {status,stdout,stderr}
  }
  const packet={id,key,revision,input:{schema:'mixwork.input/v1',eventId:'roster.7',sequence:7,operation:'snapshot',text:'夜班：陈班长'}}
  for(const invalid of [{op:'export'}, {...packet,provider:'claude'}, {...packet,key:'elsewhere'},
    {...packet,input:{...packet.input,schema:'mixwork.input/v2'}}, {...packet,input:{...packet.input,budget:99}}]){
    assert.equal((await send(invalid)).status,1)
  }
  const first=await send(packet)
  assert.equal(first.status,0,first.stderr)
  const response=JSON.parse(first.stdout)
  assert.ok(response.accepted&&response.changed)
  const duplicate=JSON.parse((await send(packet)).stdout)
  assert.ok(duplicate.duplicate)
  assert.equal(duplicate.receipt,response.receipt)
  const next=await settled(2)
  assert.equal(next.channels[0].seq,7)
  const detail=await client.invoke({op:'detail',id})
  const signal=detail.events.filter(e=>e.kind==='goal_signal').at(-1).detail
  assert.equal(signal.channels[0].head,response.receipt)
  assert.equal(signal.sample,packet.input.text)
  assert.equal(next.expires,goal.expires)
  await client.invoke({op:'channel_change',id,version:next.version,change:{action:'remove',key}})
  const revoked=await send(packet)
  assert.equal(revoked.status,1)
  assert.match(revoked.stderr,/渠道不存在/)
  assert.equal((await current()).used,2)
  assert.ok((await client.invoke({op:'verify'})).ok)
})
