import {fail} from './store.mjs'

// This object is created in trusted adapter code. Never select an adapter from a request body.
// A route represents exactly one conversation in one authenticated account.
export function channelFor(store, name, {account='', thread=''}={}) {
  if(!/^[a-z][a-z0-9_-]{0,39}$/.test(name))fail('渠道名称无效')
  const local=name==='web'
  if(!local&&(!account||!thread||typeof account!=='string'||typeof thread!=='string'))fail('缺少渠道账号或会话')
  const route=local?'web':JSON.stringify([name,account,thread])
  return {
    receive({item=null,input,nonce,provider,attachments}) {
      if(item&&!local&&store.item(item).channel!==route)fail('不能跨会话追加消息',403)
      return store.submit({item,input,nonce,provider,attachments},route)
    },
    // Return only displayable outcomes. A future transport must authorize delivery,
    // persist its own receipts and pass the last acknowledged sequence on reconnect.
    outcomes(after=0) {
      if(!Number.isSafeInteger(after)||after<0)fail('无效的读取位置')
      return store.all(`SELECT e.seq,e.item,e.run,e.at,e.kind,e.detail
        FROM events e JOIN items i ON i.id=e.item
        WHERE i.channel=? AND e.seq>? AND e.kind IN ('result','failed','cancelled')
        ORDER BY e.seq LIMIT 100`,route,after).map(e=>{
        const {detail,...id}=e
        if(e.kind!=='result')return {...id,text:e.kind==='failed'?'分析未完成，请在工作台查看详情。':'已取消分析。'}
        const {title,body,question,options}=JSON.parse(detail)
        return {...id,title,text:body,question,options}
      })
    }
  }
}
