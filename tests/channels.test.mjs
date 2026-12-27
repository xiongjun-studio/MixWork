import {test} from 'node:test'
import assert from 'node:assert/strict'
import {Store} from '../lib/store.mjs'
import {channelFor} from '../lib/channels.mjs'

test('routes isolate conversations, deduplicate by message ID and only expose public results',t=>{
  const db=new Store(':memory:',{seed:false})
  t.after(()=>db.db.close())
  const a=channelFor(db,'bot',{account:'a',thread:'a'})
  const b=channelFor(db,'bot',{account:'a',thread:'b'})
  const msg={input:'你好',nonce:'001',provider:'preview'}
  const id=a.receive(msg)
  assert.equal(a.receive(msg),id)
  const other=b.receive(msg)
  assert.notEqual(id,other)
  assert.throws(()=>b.receive({...msg,item:id,nonce:'002'}),{status:403})
  const run=db.claim()
  db.log(id,run.id,'preview','prompt','测试','内部原文')
  db.tx(()=>db.finish(run,'done','',{title:'答复',body:'你好！',summary:'完成',question:'',options:[]},'不回传原始报文'))
  const rows=a.outcomes()
  assert.equal(rows.length,1)
  assert.equal(rows[0].text,'你好！')
  assert.doesNotMatch(JSON.stringify(rows),/内部原文|原始报文/)
  assert.deepEqual(a.outcomes(rows[0].seq),[])
  assert.deepEqual(b.outcomes(),[])
  db.cancel(other)
  assert.equal(b.outcomes()[0].kind,'cancelled')
  assert.ok(db.verify().ok)
})
