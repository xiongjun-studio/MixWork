import {attachmentUI,snapshot} from './attachments.js'
const $=s=>document.querySelector(s)
const desktop=window.__TAURI__
const windows=navigator.userAgentData?.platform==='Windows'||navigator.platform?.startsWith('Win')
if(windows)document.documentElement.classList.add('windows')
const entryName=desktop?'桌面工作台':'本机网页'
const page=$('#page'),panel=$('#panel'),aside=$('#inspector')
const esc=s=>String(s??'').replace(/[<>&"']/g,ch=>({'<':'&lt;','>':'&gt;','&':'&amp;','"':'&quot;',"'":'&#39;'}[ch]))
const icon=(name,size=18)=>'<svg width="'+size+'" height="'+size+'" aria-hidden="true"><use href="/icons.svg#'+name+'"/></svg>'
const fileChoice=(windows?icon('FileInput',16):'')+'选择文件'
const btn=(act,title,ico,cls='iconbtn')=>`<button type="button" class="${cls}" data-act="${act}" title="${title}" aria-label="${title}">${icon(ico)}</button>`
const status={draft:'设计草案',queued:'排队中',running:'分析中',done:'已完成',decision:'等你决定',failed:'未完成',cancelled:'已取消'}
const glyph={layers:'Layers3',sprout:'Sprout',network:'Network',orbit:'Orbit',idea:'MessageCircle'}
const busy=i=>i?.state==='running'||i?.state==='queued'
const formats=[false,true].map(full=>new Intl.DateTimeFormat('zh-CN',{timeZone:'Asia/Shanghai',...(full?{year:'numeric'}:{}),month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',...(full?{second:'2-digit'}:{}),hour12:false}))
const dayFormat=new Intl.DateTimeFormat('zh-CN',{timeZone:'Asia/Shanghai',year:'numeric',month:'long',day:'numeric'})
const fmt=(time,full=false)=>formats[Number(full)].format(time).replaceAll('/','-')
const day=t=>dayFormat.format(t)
const time=t=>fmt(t).slice(-5)
const shortDate=t=>day(t)===day(Date.now())?'今天':day(t)===day(Date.now()-86400000)?'昨天':day(t)
const empty=(title,text='')=>`<div class="empty">${icon('Inbox',24)}<strong>${title}</strong>${text}</div>`
const pill=i=>`<span class="pill ${i.state}"><i></i>${status[i.state]}</span>`
const compact=matchMedia('(max-width: 800px)')
const wide=matchMedia('(min-width: 1140px)')
const drafts=new Map()
const pending=new Set()
const retries=new Map()
const filesUI=attachmentUI({page,panel,icon,esc,tip,resizeInput,pending})
let items=[],models=[],revision=-1,online=true,lastLog=0,navVersion=0,timer
let view='home',selected=null,detail=null,filter='',query='',archiveFilter='',historySearch='',activity=[],tab='trace'
let provider=localStorage.getItem('mixwork-model')
const selectedName=id=>!id?'未选择服务':id==='preview'?'旧版演示记录':models.find(p=>p.id===id)?.label||id
const availableModel=p=>p.available&&p.enabled!==false
const structuredModel=p=>availableModel(p)&&p.structured!==false
const canCollaborate=()=>models.some(p=>p.id===provider&&structuredModel(p))
const filePrompts=[
  ['FileText','概括内容','请概括附件的主要内容，按文件注明出处。'],
  ['ListTodo','提取待办','从附件中提取待办、负责人和截止时间，未提及的内容请留空。'],
  ['Scale','交叉核对','核对材料中的时间、数字和结论，指出冲突与需要确认的地方。']
]
const prompts=[
  ['Lightbulb','梳理想法','帮我梳理这个想法，找出最值得先验证的假设。\n\n'],
  ['ListTodo','制定计划','把下面的目标拆成可以执行和验收的步骤。\n\n'],
  ['Scale','比较方案','比较下面几种方案的收益、代价和风险，指出需要我决定的取舍。\n\n']
]

function tip(s){
  const n=$('#toast')
  n.hidden=false;n.textContent=s
  if(n.showPopover){n.popover='manual';n.showPopover()}
  clearTimeout(timer)
  timer=setTimeout(()=>{n.hidePopover?.();n.hidden=true},3200)
}
function desktopRequest(url,data){
  const [path,query]=url.split('?')
  const [op,id,action]=path.split('/')
  if(op==='items')return {op:action||'detail',id,...data}
  if(op==='log'){
    const params=new URLSearchParams(query)
    return {op,before:Number(params.get('before'))||null,q:params.get('q')||''}
  }
  return {op,...data}
}
async function request(url,data){
  if(desktop){
    try{return await desktop.core.invoke('workspace',{request:desktopRequest(url,data),epoch:workspaceLocation?.epoch??0})}
    catch(error){throw new Error(String(error))}
  }
  const res=await fetch('/api/'+url,data?{method:'POST',headers:{'Content-Type':'application/json','X-MixWork':'1'},body:JSON.stringify(data)}:{}).catch(()=>{throw Error('本机服务连接中断，请重新启动 MixWork。')})
  const result=await res.json()
  if(!res.ok)throw Error(result.error||'请求失败')
  return result
}
function controls(label,attr,ico){
  return `<button type="button" ${attr} class="iconbtn" title="${label}" aria-label="${label}">${icon(ico,19)}</button>`
}
const goalStatus={active:'跟进中',running:'分析中',decision:'等你决定',spent:'已达上限',done:'已结束',paused:'已暂停',expired:'已到期',failed:'已中断'}
const liveGoal=g=>['active','running','decision'].includes(g?.state)
const goalSource={manual:'仅用你提供的材料',workspace:'本机分析统计',file:'指定文本文件'}
const duration=h=>h===1?'1 小时':h===24?'24 小时':'7 天'
const cadence=p=>p>=60?p/60+' 小时':p+' 分钟'
function reviewerPicker(primary,id){
  if(!primary)return ''
  const others=models.filter(m=>structuredModel(m)&&m.id!==primary)
  if(!others.length)return ''
  return `<label class="reviewer-picker">交叉复核<select id="${id}" aria-label="交叉复核服务"><option value="">关闭 · 仅原服务</option>${others.map(m=>`<option value="${esc(m.id)}">按需使用 ${esc(m.label)}</option>`).join('')}</select></label>`
}
const reviewScope=id=>id?`出现待核实的异议、提名分歧、技能冲突或需裁决时，${selectedName(id)} 会收到目标、当前输入、引用材料、相关裁决、成员报告和答复，负责最后一次复核。`:''
const goalCost=(provider,budget,reviewer)=>provider==='preview'?'旧版演示已停止，记录已保留。':`最多调用 AI ${budget*6} 次，可能产生费用。自动修正和复核计入每轮 6 次的上限。`+reviewScope(reviewer)
function recentFiles(){
  const last=detail?.events.findLast(e=>e.kind==='input'&&e.detail.attachments?.files?.length)
  return last?snapshot(last.detail).files:[]
}
function goalSetup(follow){
  if(!models.some(structuredModel))return settings('持续跟进需要支持结构化 JSON 的服务。请先配置并选用服务，草稿会保留。')
  const home=follow&&view==='home',origin=follow&&view==='item'&&detail?.item.state==='done'&&!detail.goal&&
    !detail.item.archived&&detail.item.channel!=='skill_demo'?selected:null
  const scope=home?'home':origin
  const added=scope?filesUI.entries(scope):[]
  if(added.some(f=>f.error||!f.text))return tip('请先等附件读取完成，或移除无法读取的附件')
  const past=origin?recentFiles().filter(f=>!added.some(x=>x.name===f.name&&x.text===f.text)):[]
  const files=[...added,...past]
  const last=origin&&detail.events.findLast(e=>e.kind==='input')
  const typed=scope?$('.composer textarea')?.value||'':''
  const draft=typed.trim()?typed:last?snapshot(last.detail).message:origin?detail.item.title:added.length?'持续核对所选材料，列出缺口并等待补证。':''
  const primary=canCollaborate()?provider:''
  dismiss()
  const choices=(list,current,show)=>list.map(value=>`<option value="${value}" ${value===current?'selected':''}>${show(value)}</option>`).join('')
  panel.innerHTML=`<div class="ptop"><h2>${origin?'跟进这件事':'新建长期目标'}</h2>${btn('close','关闭','X')}</div>
  <div class="settingsbody goal-editor goal-setup">
    <label>希望持续推进什么？<textarea id="goalTarget" rows="6" maxlength="1600" placeholder="例如，持续核对交接记录，找出重复和遗漏">${esc(draft)}</textarea></label>
    <p id="goalLength" class="goal-over" role="status" hidden></p>
    ${origin?'<small>原对话会保留。只带上这里填写的目标和勾选的附件。</small>':''}
    ${files.length?`<fieldset class="handoff-files"><legend>带上哪些附件？<span id="goalFileCount" role="status"></span></legend>
      ${files.map((f,n)=>`<label><input type="checkbox" data-snapshot="${n}" ${n<added.length?'checked':''}><span>${esc(f.name)}</span><small>${n<added.length?'本次添加':'上次发送'} · ${f.text.length} 字</small></label>`).join('')}
      <small>只使用这次勾选的文字，原文件改动不会自动同步。</small></fieldset>`:''}
    ${primary?'':`<p class="goal-method-warning">${provider?esc(selectedName(provider))+' 无法用于持续跟进。':''}请选择用于本次跟进的服务。</p>`}
    <div class="goal-fields goal-limits">
      <label>分析方式<select id="goalProvider">${primary?'':'<option value="" selected disabled>请选择服务</option>'}${models.filter(structuredModel).map(p=>`<option value="${esc(p.id)}" ${p.id===primary?'selected':''}>${esc(p.label)}</option>`).join('')}</select></label>
      <label>跟进多久<select id="goalHours">${choices([1,24,168],24,duration)}</select></label>
      <label>最多分析几轮<select id="goalBudget">${choices([1,3,5,10],3,x=>x+' 轮')}</select></label>
    </div>
    <details class="goal-advanced" ${origin||files.length?'':'open'}>
      <summary>完成标准、跟进来源与复核 ${icon('ChevronDown',16)}</summary>
      <label>验收要求 <small>可选</small><textarea id="goalCriterion" rows="2" maxlength="500" placeholder="例如，标出重复内容并列出未完成事项"></textarea></label>
      <div class="goal-fields">
        <label>跟进哪些信息<select id="goalSource"><option value="manual">仅用你提供的材料</option><option value="file">定期读取文本文件</option><option value="workspace">本机分析统计</option></select></label>
        <label>检查间隔<select id="goalPeriod">${choices([1,15,60,360],15,cadence)}</select></label>
        <div id="goalReviewerRow"></div>
      </div>
      <div id="goalFileRow" hidden><label for="goalFile">本机文件</label><div class="row"><input id="goalFile" placeholder="选择 .md 或 .txt 文件，也可输入绝对路径"><button class="soft" data-act="goal-pick">${fileChoice}</button></div></div>
    </details>
    <p class="goal-info" role="status"></p>
  </div>
  <div class="row goal-submit"><small></small><button class="primary" data-act="goal-create">启动目标 ${icon('ArrowUpRight',15)}</button></div>`
  const update=()=>{
    const source=$('#goalSource').value,p=$('#goalProvider').value
    const selector=$('#goalReviewerRow')
    if(selector.dataset.primary!==p){
      if(!primary&&!create.dataset.submitting)create.disabled=!p
      selector.dataset.primary=p
      selector.innerHTML=reviewerPicker(p,'goalReviewer')
    }
    $('#goalFileRow').hidden=source!=='file'
    const note={manual:'先分析已有材料。没有后续任务时，会等你补充信息。',file:'定期读取指定文件全文（最多 12000 字符），并在本机保存记录。请勿选择含密钥的文件。',workspace:'只检查本机普通分析的完成、失败和取消次数。'}[source]
    const rounds=Number($('#goalBudget').value)
    const count=panel.querySelectorAll('[data-snapshot]:checked').length
    if(files.length)$('#goalFileCount').textContent=count?`已选 ${count} / ${files.length} 份`:'未选附件'
    const audience=p?'目标、材料和相关记录会发送给所选服务。':''
    $('.goal-info').textContent=note+audience+(audience?goalCost(p,rounds,$('#goalReviewer')?.value):'')
    const service=p?selectedName(p)+' · 最多 '+rounds*6+' 次调用，可能收费':'请选择分析方式'
    const summary=[service,files.length?(count?'带上 '+count+' 份附件':'不带附件'):'',
      source==='file'?'定期读取文件':'','关闭窗口后继续'].filter(Boolean)
    $('.goal-submit small').textContent=summary.join(' · ')
  }
  const create=panel.querySelector('[data-act="goal-create"]')
  create.handoff={files,origin,scope,added:added.length}
  const target=$('#goalTarget')
  const checkLength=()=>{
    const over=target.value.trim().length-1600
    const warn=$('#goalLength')
    warn.hidden=over<=0
    warn.textContent=over>0?'目标超出 '+over+' 个字符，请精简到 1600 字以内。原稿已保留。':''
    target.setAttribute('aria-invalid',String(over>0))
  }
  target.oninput=checkLength
  checkLength()
  $('.goal-editor').onchange=update
  update()
  panel.showModal()
  $('#goalTarget').focus()
}
function goalInterruption(g){
  if(g.state!=='failed'||!detail||detail.goal?.item!==g.item)return ''
  const failure=detail.events.findLast(e=>e.kind==='goal_outcome')?.detail.failure
  if(!failure)return ''
  const repeated=failure.count>1?`同一份材料已连续中断 ${failure.count} 次。`:''
  if(failure.kind==='login')return repeated+'请先恢复服务登录，再重试本轮。'
  if(failure.kind==='not_started')return repeated+'请先确认分析服务已安装且可以启动。'
  if(['timeout','output_limit'].includes(failure.kind)){
    const why=failure.kind==='timeout'?'等待答复超时。':'服务返回的内容过长。'
    return repeated+why+(repeated?'建议先检查服务或缩小材料范围，避免重复计费。':'请先确认原请求的处理情况。确认重试相同材料时，会要求服务精简输出。')
  }
  return repeated?repeated+'请先查看中断原因，避免重复计费。':''
}
function goalProgress(g){
  if(g.provider==='preview')return '旧版演示已停止，记录已保留。如需继续，请用已选的模型服务新建目标。'
  if(g.state==='paused')return '已停止检查，恢复跟进后才会继续。'
  if(g.state==='expired')return '跟进时间已到。如需继续，请重新授权。'
  if(g.state==='spent')return '已用完本次授权的轮次。如需继续，请重新授权。'
  if(g.state==='decision')return '请在下方选择或填写你的决定。'
  if(g.state==='failed')return goalInterruption(g)||'已暂停自动跟进。请先查看下方的中断原因，再决定是否重试。'
  if(g.state==='active'){
    if(g.reason?.includes('未能读取'))return g.reason
    if(g.planCurrent===false&&g.task)return '依据已变化，将在下次检查时重新判断。'
    if(g.task)return '下一步　'+g.task
    if(g.reason?.includes('等待新材料后再继续'))return g.reason
    if(!g.enabledCount&&g.used&&/等待新证据|材料没有变化|等待新材料/.test(g.reason))
      return g.channelCount?'所有来源已停用。你可以补充新信息，或重新启用来源。':'正在等你补充新信息。也可以添加信息来源，让系统自动检查。'
    if(g.reason==='等待新证据')return '正在等待来源更新。有新材料时再分析。'
  }
  return g.reason||'正在读取首批材料'
}
function reviewAdjustment(a){
  if(!a)return ''
  const [first,second]=a.baselineCalls
  const before=first===second?`每轮调用 ${first} 次`:`分别调用 ${first}、${second} 次`
  if(a.kind==='team')return `<div>协作调整　${esc(a.message)}</div>
    <div>调整前连续两轮有一位成员的贡献未获认可，${esc(before)}。本轮调用 ${esc(a.calls)} 次。</div>`
  return `<div>复核调整　${esc(a.message)}</div>
    <div>调整前连续两轮因格式问题重新复核，${esc(before)}。本轮调用 ${esc(a.calls)} 次。</div>`
}
function goalPlanBody({goal:g,events}){
  const outcomes=new Map(events.filter(e=>e.kind==='goal_outcome').map(e=>[e.run,e.detail]))
  const rounds=events.filter(e=>e.kind==='team_round'&&e.detail?.autonomous)
  const last=rounds.at(-1)?.detail
  if(!last)return empty('计划尚未生成','首轮复核通过后可查看。')
  const plan=last.roadmap,active=g.planCurrent&&g.state!=='done'
  const pending=plan.pending
  const queue=active&&g.task&&!pending.length?[{task:g.task}]:pending
  const running=g.state==='running'
  const waiting=g.state==='active'&&!g.task&&last.check.outcome==='wait'
  const next=['active','running'].includes(g.state)&&g.task&&queue[0]?.task===g.task
  const status=g.state==='done'?'目标已结束，以下为过去的核对记录。':
    !g.planCurrent?'材料或可用范围已有变化，原计划仅供回顾。':
    waiting&&last.check.next?'等待补充　'+last.check.next:
    running?'正在核对，复核通过后更新计划。':goalProgress(g)
  return `<h3>${esc(g.target)}</h3>
    ${g.criterion?`<p>完成标准　${esc(g.criterion)}</p>`:''}
    ${active&&next&&!running?'':`<p class="plan-status" role="status">${esc(status)}</p>`}
    ${active&&queue.length?`<h3>后续安排</h3><ol class="plan-steps">
      ${queue.map((step,i)=>`<li class="${!i&&next?'upcoming':''}"><span>${i+1}</span>
        <div><strong>${!i&&next?(running?'核对中':'下一步')+' · ':''}${esc(step.task)}</strong>
        ${step.criterion?`<small>${esc(step.criterion)}</small>`:''}</div></li>`).join('')}</ol>
      ${queue.length>g.budget-g.used+(running?1:0)?'<p>剩余轮次可能不足。用完后会暂停，等待你重新授权。</p>':''}`:''}
    <h3>核对记录 · ${rounds.length} 轮</h3>
    ${rounds.reverse().map(({detail:d,seq,run},i)=>`<details data-plan-seq="${seq}" ${!i?'open':''}>
      <summary>第 ${rounds.length-i} 轮　${esc(d.issue)}</summary>
      <div>${esc(d.criterion)}</div>
      ${d.check?.proof?`<blockquote>${esc(d.check.proof)}</blockquote>`:''}
      ${outcomes.get(run)?.progress?`<div>跟进调整　${esc(outcomes.get(run).progress.reason)}</div>`:''}
      ${reviewAdjustment(outcomes.get(run)?.adaptation)}
      ${d.roadmap?.change?`<div>调整原因　${esc(d.roadmap.change)}</div>`:''}
      ${(i||!active)&&d.roadmap?.pending?.length?`<div>当时的安排　${d.roadmap.pending.map(s=>esc(s.task)).join(' → ')}</div>`:''}
      </details>`).join('')}`
}
function goalPlan(){
  panel.innerHTML=`<div class="ptop"><h2>跟进计划</h2>${btn('close','关闭','X')}</div>
    <div id="goalPlan" class="settingsbody">${goalPlanBody(detail)}</div>`
  panel.showModal()
}
function goalPanel(g,archived){
  const renew=g.used>=g.budget||g.state==='expired'||Date.now()>=g.expires
  const action=g.state==='failed'?(renew?'renew_retry':'retry'):liveGoal(g)?'pause':renew?'renew':'resume'
  const controls=archived||g.state==='done'||g.provider==='preview'?'':`<button class="soft" data-act="goal-${action}">${{pause:'暂停',renew:'重新授权',resume:'继续',retry:'重试本轮',renew_retry:'授权并重试'}[action]}</button>`
  const next=g.state==='active'&&(g.enabledCount||g.task)&&g.due&&g.due<g.expires
  const timing=g.state==='active'?(next?'下次检查 '+fmt(g.due):'跟进至 '+fmt(g.expires)):''
  const summary=archived?'已归档。恢复对话后可查看目标设置。':goalProgress(g)
  const plan=g.planCurrent!=null?`<button type="button" class="plan-entry" data-act="goal-plan">${icon('ListTodo',14)}跟进计划</button>`:''
  const hints=g.discovery
  const discovery=hints?.total||hints?.absent?`<button type="button" data-act="goal-discovery" class="discovery-entry">${icon('Search',13)}${hints.total?'发现线索 · '+hints.total+' 条':hints.absent+' 条线索未再出现'}${icon('ChevronRight',13)}</button>`:''
  return `<div class="goal-strip"><div class="goal-line">
      <strong>${icon('Orbit',16)}长期目标</strong><span class="mon-state ${liveGoal(g)?'on':''}">${goalStatus[g.state]}</span>
      <small>${g.used} / ${g.budget} 轮</small>
      <span class="goal-actions">${controls}${btn('goal-info','目标详情','SlidersHorizontal')}</span></div>
    <p title="${esc(summary)}">${esc(summary)}</p>
    <small>${esc(selectedName(g.provider))}${g.provider==='preview'?'':`　·　<button class="goal-sources" data-act="goal-sources" title="管理信息来源">${icon('Cable',13)}${esc(g.channelCount?goalSources(g):g.state==='active'?'添加信息来源':'信息来源')}</button>${timing?'　·　'+timing:''}`}</small>${plan}${discovery}</div>`
}
function discoveryBody(hints){
  if(!hints?.total&&!hints?.absent)return empty('当前没有可展示的线索','观察材料或可用范围已经变化。')
  const {total,absent,items}=hints
  const status={new:'新发现',ongoing:'持续出现'}
  return `<p class="discovery-caption">当前 ${total} 条${total>items.length?'，展示其中 '+items.length+' 条':''}。仅供核对，不会自动写入记忆或追加分析轮次。</p>
    ${absent?`<p class="discovery-absent">${absent} 条旧线索未再出现，仍需核实问题是否解决。</p>`:''}
    ${items.map(x=>`<section class="discovery-card">
      <header><strong>${esc(x.title)}</strong><small class="${x.status==='new'?'fresh':''}">${status[x.status]||'待核对'}</small></header>
      <div class="discovery-lines">${x.quotes.map((quote,i)=>`<div><small>第 ${esc(x.lines[i])} 行</small><span>${esc(quote)}</span></div>`).join('')}</div>
      <footer><span>${esc(x.label)}</span><button type="button" data-act="goal-evidence" data-lines="${esc(JSON.stringify(x.lines))}" data-head="${esc(x.head)}">查看原始记录 #${esc(x.head)} ${icon('ArrowUpRight',14)}</button></footer>
    </section>`).join('')}`
}
function goalDiscovery(){
  panel.innerHTML=`<div class="ptop"><h2>发现线索</h2>${btn('close','关闭','X')}</div>
    <div id="goalDiscovery" class="settingsbody">${discoveryBody(detail.goal.discovery)}</div>`
  panel.showModal()
}
function goalSources(g,full=false){
  if(g.channelCount&&!g.enabledCount)return '所有来源已停用'
  if(g.channelNames?.length){
    if(!full&&g.channelNames.length>1)return '已启用 '+g.channelNames.length+' 个渠道'
    return g.channelNames.join('、')+(full&&g.file?' · '+g.file:'')
  }
  return (full&&g.file)||goalSource[g.source]||goalSource.manual
}
function goalDetails(g,action){
  const retry=action==='retry'||action==='renew_retry'
  const renew=action==='renew'||action==='renew_retry'
  const confirm=retry||renew||['resume','stop'].includes(action)
  const heading={renew:'重新授权',resume:'继续目标',stop:'结束目标',retry:'重试本轮',renew_retry:'授权并重试'}[action]||'目标详情'
  const cost=goalCost(g.provider,renew?g.budget:g.budget-g.used,g.reviewer)
  const limits=renew?'重新授权 '+duration(g.hours)+'，最多 '+g.budget+' 轮。':action==='resume'||retry?'沿用剩余期限和轮次。':''
  const message=action==='stop'?'结束后不再观察或推进。正在执行的工作将取消，原有记录会保留。':
    g.provider==='preview'?cost:limits+cost+(retry?'将重新读取已授权来源，沿用当前补充材料。即使内容未变也会重新分析一轮，原中断记录保留。':
    confirm?'有新证据或后续任务时按授权推进。':'关窗仍会运行。关机后需重新打开应用。')
  panel.innerHTML=`<div class="ptop"><h2>${heading}</h2>${btn('close','关闭','X')}</div><div class="settingsbody goal-editor">
    <h3>${esc(g.target)}</h3><p>${esc(g.criterion||'由系统为每轮任务制定验收标准')}</p>
    ${desktop&&!confirm?`<div class="goal-folder">${storageButton('goal','打开目标资料夹')}<small>仅存放本地文件，需另选观察来源。</small></div>`:''}
    ${g.provider!=='preview'&&!confirm&&g.channelCount!=null?`<button class="channel-entry" data-act="goal-channels">${icon('Cable',17)}信息渠道<small>${g.enabledCount} / ${g.channelCount} 已启用</small>${icon('ChevronRight',15)}</button>`:''}
    ${[['观察来源',goalSources(g,true)],['分析方式',selectedName(g.provider)],['交叉复核',g.reviewer?'按需使用 '+selectedName(g.reviewer):'关闭'],['检查间隔',cadence(g.period)],['已用轮次',g.used+' / '+g.budget],['上次观察',g.observed?fmt(g.observed,true):'尚未观察'],['授权截止',fmt(g.expires,true)],['最近状态',g.reason],['后续任务',g.task]].filter(([,v])=>v).map(([k,v])=>`<div class="goal-field"><small>${k}</small><span>${esc(v)}</span></div>`).join('')}
    ${retry&&goalInterruption(g)?`<p class="goal-info">${esc(goalInterruption(g))}</p>`:''}
    <p class="goal-info">${esc(message)}</p>
    ${confirm?`<button class="primary" data-act="goal-confirm" data-version="${g.version}" data-action="${action}">确认${heading}</button>`:g.state!=='done'&&!detail.item.archived?'<button class="soft" data-act="goal-stop">结束目标</button>':''}
  </div>`
  if(!panel.open)panel.showModal()
}
async function goalAction(b){
  const act=b.dataset.act.slice(5)
  if(act==='new'||act==='track')return goalSetup(act==='track')
  if(act==='ask'){
    const reply=detail.events.find(e=>e.seq===Number(b.dataset.seq)&&e.kind==='result')
    if(!reply||!detail.goal)return
    if(drafts.get('home')?.trim()||filesUI.entries('home').length||pending.has('home'))
      return tip('首页还有未发送的内容，请先处理首页草稿。')
    // Stage only the answer the user chose. No automatic call or goal mutation.
    const question=$('[data-form="goalNote"] textarea')?.value||''
    if(question)drafts.set('home',question)
    filesUI.stageAnswer(reply)
    clearFilters()
    location.hash='home'
    return
  }
  if(act==='sources'){
    if(reading)leaveReader(false)
    return goalChannels()
  }
  if(act==='connect'){
    const suggestion=activeRequest()
    if(!suggestion||suggestion.run!==b.dataset.run)return tip('目标已更新，请查看最新一轮')
    return goalChannels(suggestion)
  }
  if(act==='channels')return goalChannels()
  if(act==='plan')return goalPlan()
  if(act==='discovery')return goalDiscovery()
  if(act==='return')return leaveReader()
  if(act==='supply')return supplyMaterial(b.dataset.run)
  if(act==='evidence'||act==='source'){
    const lines=b.dataset.lines?JSON.parse(b.dataset.lines):[]
    return readEvidence(b,Number(b.dataset.head),lines)
  }
  if(act==='pick'){
    const field=$('#goalFile')
    b.disabled=true
    try{
      const path=await desktop.core.invoke('choose_observation')
      if(field.isConnected&&path){
        if(!/\.(md|txt)$/i.test(path))return tip('请选择 .md 或 .txt 文件')
        field.value=path
      }
    }catch(e){tip(String(e))}finally{b.disabled=false}
    return
  }
  if(['info','stop','renew','resume','retry','renew_retry'].includes(act))return goalDetails(detail.goal,act)
  b.disabled=true
  try{
    if(act==='create'){
      const field=name=>$('#goal'+name).value.trim()
      const source=field('Source')
      const spec={target:field('Target'),criterion:field('Criterion'),provider:field('Provider'),source,
        file:source==='file'?field('File'):'',budget:+field('Budget'),hours:+field('Hours'),period:+field('Period')}
      if(!models.some(m=>m.id===spec.provider&&structuredModel(m)))return tip('请选择可用于持续跟进的服务')
      if($('#goalReviewer')?.value)spec.reviewer=$('#goalReviewer').value
      if(!spec.target||spec.target.length>1600){
        $('#goalTarget').focus()
        return tip(!spec.target?'请填写目标':'请将目标精简到 1600 字以内')
      }
      if(source==='file'&&!spec.file){
        $('.goal-advanced').open=true
        $('#goalFile').focus()
        return tip('请选择一个文件，或填写完整路径')
      }
      const {files,origin,scope,added}=b.handoff
      const picked=[...panel.querySelectorAll('[data-snapshot]:checked')].map(el=>+el.dataset.snapshot)
      const attachments=picked.map(n=>({name:files[n].name,text:files[n].text}))
      const key=JSON.stringify([spec,picked])
      if(b.dataset.key!==key){b.dataset.key=key;b.dataset.nonce=crypto.randomUUID?.()||crypto.getRandomValues(new Uint32Array(4)).join('-')}
      b.dataset.submitting='1'
      const {id}=await request('goal_create',{spec:{...spec,nonce:b.dataset.nonce},origin,attachments})
      if(scope&&drafts.get(scope)?.trim()===spec.target)drafts.delete(scope)
      if(added&&picked.filter(n=>n<added).length===added)filesUI.clear(scope)
      if(!b.isConnected||!panel.open)return
      panel.close();clearFilters();location.hash='item/'+id
    }else{
      const action=b.dataset.action||act
      await request('goal_control',{id:selected,version:Number(b.dataset.version||detail.goal.version),action})
      panel.close()
    }
  }finally{
    delete b.dataset.submitting
    b.disabled=act==='create'&&b.isConnected&&!$('#goalProvider').value
    await refresh(true)
  }
}


// The current service advertises supported channel types. Editing a channel
// never changes the goal's model, review service, deadline or remaining rounds.
let refreshChannels
const channelHealth={waiting:'等待材料',ok:'正常',error:'检查异常',paused:'已暂停'}
const channelActions={add:'添加渠道',edit:'编辑渠道',pause:'暂停渠道',resume:'恢复渠道',remove:'移除渠道',input:'接入与投递'}
function channelEventId(){
  if(crypto.randomUUID)return crypto.randomUUID()
  // The desktop fixture may use an insecure local origin without randomUUID.
  const bytes=crypto.getRandomValues(new Uint8Array(16))
  bytes[6]=bytes[6]&15|64
  bytes[8]=bytes[8]&63|128
  return Array.from(bytes,(v,i)=>([4,6,8,10].includes(i)?'-':'')+v.toString(16).padStart(2,'0')).join('')
}
async function goalChannels(suggestion){
  const id=selected
  panel.innerHTML=`<div class="ptop"><div class="channel-bar">${btn('goal-info','返回目标详情','ChevronLeft')}<h2>信息渠道</h2></div>${btn('close','关闭','X')}</div>
    <div id="goalChannels" class="settingsbody goal-editor"><div id="channelBody">正在读取…</div><div class="channel-error" role="alert"></div></div>`
  if(!panel.open)panel.showModal()
  const root=$('#goalChannels'),body=$('#channelBody'),error=root.querySelector('.channel-error')
  const alive=()=>root.isConnected&&panel.open&&selected===id
  let data,mode='list',current,saving=false,serial=0,retry
  const kindOf=k=>data.catalog.find(source=>source.kind===k)
  const readonly=()=>data.archived||data.state==='done'
  const writable=()=>!readonly()&&!['running','decision'].includes(data.state)
  const canInput=ch=>!readonly()&&ch.enabled&&data.state==='active'&&data.expires>Date.now()&&data.used<data.budget
  const button=(action,text,style='soft',disabled=false)=>`<button type="button" data-channel="${action}" class="${style}" ${disabled?'disabled':''}>${text}</button>`
  const notice=()=>{
    const provider=data.provider==='preview'?'旧版记录，已停止跟进。':'材料可能发给 '+selectedName(data.provider)+(data.reviewer?' 和复核服务 '+selectedName(data.reviewer):'')+'。'
    return `<p class="goal-info">${esc(provider)}沿用原授权 · 已用 ${data.used} / ${data.budget} 轮 · 截止 ${fmt(data.expires,true)}。${data.state==='active'?'新材料可能触发分析。':!liveGoal(data)&&!readonly()?'配置不会自动恢复目标。':''}</p>`
  }
  function channelCard(ch,index){
    const type=kindOf(ch.kind)
    const receive=type?.config==='inbox'
    return `<section class="channel-card" data-channel-index="${index}">
      <div class="channel-bar"><strong>${esc(ch.label)}</strong><span class="channel-status ${esc(ch.health)}">${channelHealth[ch.health]||'待检查'}</span></div>
      <small>${esc(type?.label||ch.kind)} · ${ch.observed?fmt(ch.observed,true):'尚未观察'}${receive&&ch.seq?' · 序号 '+ch.seq:''}</small>
      ${ch.location?`<code>${esc(ch.location)}</code>`:''}
      ${ch.summary?`<p>${esc(ch.summary)}</p>`:''}
      <div class="channel-actions">
        ${receive?button('input',canInput(ch)?'接入与投递':'接入信息','channel-open'):''}
        ${readonly()?'':button('edit','编辑','',!writable()||!type)+(ch.enabled?button('pause','暂停',''):button('resume','恢复','',!writable()))+button('remove','移除','channel-remove')}
      </div></section>`
  }
  function showList(){
    const reason=readonly()?'目标已结束或归档，仅可查看。':data.state==='running'?'本轮正在执行。暂停或移除渠道也会停止本轮并暂停目标。':
      data.state==='decision'?'等待人工裁决。完成裁决后可添加、编辑或恢复。':data.channels.length>=8?'已达 8 个渠道上限。':''
    body.innerHTML=`<div class="channel-bar"><strong>${goalStatus[data.state]} · ${data.channels.length} / 8 个渠道</strong>
        ${button('reload',icon('RotateCcw',15)+'刷新','channel-reload')}
        ${readonly()?'':button('add',icon('Plus',15)+'添加渠道','primary',!writable()||data.channels.length>=8||!data.catalog.length)}
      </div><p>${reason||'目标和补充材料始终保留。每轮合计最多 12,000 字符，超出时跳过本轮。'}</p>
      ${data.channels.map(channelCard).join('')||`<div class="channel-empty">${icon('Inbox',21)}暂未接入渠道，当前仅使用目标与补充材料。</div>`}
      ${notice()}`
  }
  function settings(type){
    $('#channelDescription').textContent=type.description
    $('#channelPathRow').hidden=type.config!=='path'
    if(!current)$('#channelLabel').value=type.label
  }
  function inbox(){
    const sequence=(current.seq||0)+1
    const example=JSON.stringify({id,key:current.key,revision:current.revision,input:{schema:'mixwork.input/v1',eventId:channelEventId(),sequence,operation:'snapshot',text:'替换为完整材料'}},null,2)
    const field=(label,v)=>`<dt>${label}</dt><dd>${esc(v)}</dd>`
    return `<details class="channel-example" ${canInput(current)?'':'open'}><summary>用其他工具投递 · 接入信息与示例</summary>
      <dl class="channel-identity">
      ${field('目标 id',id)}${field('渠道 key',current.key)}${field('版本 revision',current.revision)}${field('下一序号',sequence)}
      ${field('协议','mixwork.input/v1')}</dl>
      <small>本机服务运行时，用 <code>MixWork --mixwork-input</code> 从标准输入接收一条 JSON。</small>
        <p>每份新快照使用新的事件编号和递增序号。未收到回执时，请原样重试。</p>
        <textarea readonly aria-label="投递示例" rows="11">${esc(example)}</textarea></details>
      ${canInput(current)?`<label>操作<select id="channelOperation"><option value="snapshot">投递完整快照</option><option value="clear">清空当前快照</option></select></label>
        <label id="channelInputRow">本次材料<textarea id="channelText" maxlength="12000" placeholder="填写完整文本，新快照会替换上一份"></textarea></label>
        <p>新快照会唤醒目标，重复内容不会启动分析。清空后历史记录仍可追溯。</p>`:'<p>仅在目标跟进中、渠道已启用且尚有授权轮次时可投递。</p>'}`
  }
  function editor(){
    const fields=['add','edit'].includes(mode),input=mode==='input'
    const type=current&&kindOf(current.kind)
    const stops=['pause','remove'].includes(mode)&&data.state==='running'
    const reset=['edit','pause','remove'].includes(mode)
    const action=mode==='add'?'确认添加':mode==='edit'?'保存修改':input?'投递快照':'确认'+channelActions[mode].slice(0,2)
    body.innerHTML=`<div class="channel-bar"><strong>${channelActions[mode]}</strong>${button('reload','返回列表','channel-reload')}</div>
      ${current?`<h3>${esc(current.label)}</h3>`:''}
      ${fields?`<label>渠道类型<select id="channelKind" ${current?'disabled':''}>${data.catalog.map(t=>
        `<option value="${esc(t.kind)}" ${t.kind===current?.kind?'selected':''}>${esc(t.label)}</option>`).join('')}</select></label>
        <p id="channelDescription"></p>
        <label>名称<input id="channelLabel" maxlength="40" value="${esc(current?.label)}"></label>
        <div id="channelPathRow"><label for="goalFile">文件路径</label><div class="row"><input id="goalFile" placeholder="选择文件或填写绝对路径" value="${esc(current?.location)}">
        <button class="soft" data-act="goal-pick">${fileChoice}</button></div></div>`:input?inbox():`<p>${esc(type?.label||current.kind)} ${esc(current.location)}</p>`}
      ${stops?'<div class="channel-caution">同时中止当前轮次并暂停目标，已发送的材料无法收回。</div>':''}
      ${input?'':`<p>渠道变更后，旧材料留档，后续不再带入旧对话和成员经验。${reset&&type?.config==='inbox'?'原快照停止使用，之后需重新投递。':''}</p>`}
      ${notice()}
      ${input&&!canInput(current)?'':`<div class="row">${button('reload','取消')}${button('save',action,mode==='remove'?'primary channel-danger':'primary')}</div>`}`
    if(fields)settings(type||data.catalog[0])
    if(input)body.querySelector('.channel-example textarea').onclick=e=>e.target.select()
  }
  function show(action='list',ch){
    mode=action;current=ch;retry=null;error.textContent=''
    if(mode==='list')showList()
    else editor()
  }
  function fail(message){
    error.textContent=message
    error.scrollIntoView({block:'nearest'})
  }
  async function load(force=false){
    const n=++serial
    try{
      const next=await request('channels',{id})
      if(n!==serial||!alive()||saving)return
      if(!force&&mode!=='list'){
        const ch=next.channels.find(c=>c.key===current?.key)
        const stale=mode==='input'?(!ch||ch.revision!==current.revision||ch.seq!==current.seq||next.state!==data.state):next.version!==data.version
        if(stale&&body.querySelector('[data-channel=save]')){
          body.querySelector('[data-channel=save]').disabled=true
          fail('目标或渠道已变化，请返回列表核对后重试。')
        }
        return
      }
      if(!force&&JSON.stringify(next)===JSON.stringify(data))return
      data=next
      show()
    }catch(e){
      if(!alive())return
      if(!data)body.innerHTML=button('reload','重新读取')
      fail(e.message)
    }
  }
  function change(){
    if(!['add','edit'].includes(mode))return {action:mode,key:current.key}
    const kind=$('#channelKind').value,label=$('#channelLabel').value.trim()
    const path=kindOf(kind).config==='path',location=path?$('#goalFile').value.trim():''
    if(!label)throw Error('请填写渠道名称')
    if(path&&!location)throw Error('请选择文件或填写绝对路径')
    return {action:mode,label,location,...(current?{key:current.key}:{kind})}
  }
  async function send(){
    const operation=$('#channelOperation').value,text=operation==='clear'?'':$('#channelText').value
    if(operation==='snapshot'&&!text.trim())throw Error('请填写完整材料')
    if(retry?.operation!==operation||retry?.text!==text)retry={schema:'mixwork.input/v1',eventId:channelEventId(),sequence:(current.seq||0)+1,operation,text}
    const reply=await request('channel_input',{id,key:current.key,revision:current.revision,input:retry})
    if(!reply.accepted&&!reply.duplicate)throw Error('未接收这份材料，请核对接入信息。')
    return reply.duplicate?'已接收相同事件，未重复投递':operation==='clear'?'已清空当前快照':'已接收快照'
  }
  async function save(){
    saving=true
    body.inert=true
    try{
      const newInbox=suggestion?.kind==='inbox'&&mode==='add'&&$('#channelKind').value==='inbox'
        &&!data.channels.some(ch=>ch.kind==='inbox')
      let message='渠道配置已更新'
      if(mode==='input')message=await send()
      else data=await request('channel_change',{id,version:data.version,change:change()})
      if(!alive())return
      tip(message)
      if(mode!=='input')show()
      saving=false
      await load(true)
      if(newInbox&&alive()&&mode==='list'){
        const inboxes=data.channels.filter(ch=>ch.kind==='inbox')
        if(inboxes.length===1&&canInput(inboxes[0])){
          show('input',inboxes[0])
          root.scrollTop=0
        }
      }
      await refresh(true)
    }catch(e){if(alive())fail(e.message)}
    finally{body.inert=false;saving=false}
  }
  body.addEventListener('change',e=>{
    if(e.target.id==='channelKind')settings(kindOf(e.target.value))
    if(e.target.id==='channelOperation'){
      const clear=e.target.value==='clear'
      $('#channelInputRow').hidden=clear
      body.querySelector('[data-channel=save]').textContent=clear?'确认清空':'投递快照'
    }
  })
  body.addEventListener('click',e=>{
    const button=e.target.closest('[data-channel]')
    if(!button||saving||!alive())return
    const action=button.dataset.channel
    if(action==='save')return save()
    if(action==='reload')return load(true)
    const index=button.closest('[data-channel-index]')?.dataset.channelIndex
    show(action,data.channels[index])
    root.scrollTop=0
  })
  refreshChannels=load
  await load(true)
  if(!suggestion||!alive()||!data||mode!=='list'||!writable()||data.state!=='active'
    ||activeRequest()?.run!==suggestion.run||data.version!==detail.goal.version)return
  const type=kindOf(suggestion.kind)
  if(!type)return
  const matches=data.channels.filter(ch=>ch.kind===type.kind)
  if(!matches.length&&data.channels.length<8){
    show('add')
    $('#channelKind').value=type.kind
    settings(type)
  }else if(matches.length===1&&type.config==='inbox'&&canInput(matches[0])){
    show('input',matches[0])
  }
}

function sidebar(){
  const navLink=(route,label,ico,active)=>`<a href="#${route}" aria-label="${label}" title="${label}" ${active?'aria-current="page"':''}>${icon(ico,21)}</a>`
  $('#rail').innerHTML=`<a href="#home" title="MixWork · 新对话" class="logo"><img src="/mark.svg" width="32" alt="MixWork"></a>
    <div class="railmenu">${navLink('home','新对话','MessageCircle',view==='home'||view==='item')}${btn('search','搜索对话','Search')}
      ${desktop?navLink('artifacts','成果库','Layers3',view==='artifacts')+navLink('abilities','能力库','Shapes',view==='abilities')+navLink('memory','记忆与依据','BookOpen',view==='memory')+navLink('watch','运行检查','Activity',view==='watch'):''}${navLink('log','操作记录','History',view==='log')}${navLink('archive','归档','Archive',view==='archive')}</div>
    ${btn('settings','运行设置','Settings2')}`
  if(!$('#threads')){
    $('#library').innerHTML=`<div class="libtop">
      <label class="search">${icon('Search',16)}<input type="search" id="lookup" placeholder="搜索对话" aria-label="搜索对话"></label>
      <label class="filter" title="按状态筛选">${icon('ListFilter',18)}
      <select id="filter" aria-label="按状态筛选"><option value="">全部状态</option>${Object.entries(status).map(([k,v])=>`<option value="${k}">${v}</option>`).join('')}</select></label>
    </div><a href="#home" class="new">${icon('SquarePen',17)}新对话${icon('Plus',16)}</a>
    ${desktop?`<button class="new goal-new" data-act="goal-new">${icon('Orbit',17)}新建长期目标${icon('Plus',16)}</button>
      <a href="#artifacts" class="new shelf-link">${icon('Layers3',17)}成果库${icon('ChevronRight',15)}</a>
      <a href="#abilities" class="new abilities-link">${icon('Shapes',17)}能力库${icon('ChevronRight',15)}</a>
      <a href="#memory" class="new memory-link">${icon('BookOpen',17)}记忆与依据${icon('ChevronRight',15)}</a>
      <a href="#watch" class="monitor-link new"></a>`:''}<div id="threads"></div><button class="foot" data-act="settings"><span class="live"></span>${icon('ChevronRight',14)}</button>`
  }
  updateMonitor(monitor)
  $('#library .new').classList.toggle('current',view==='home')
  $('.shelf-link')?.classList.toggle('current',view==='artifacts')
  $('.abilities-link')?.classList.toggle('current',view==='abilities')
  $('.memory-link')?.classList.toggle('current',view==='memory')
  if(desktop){
    const scope=selected||location.hash.match(/^#(?:artifacts|memory)\/([\w-]+)/)?.[1]
    const current=items.find(x=>x.id===scope)
    if(current){
      $('.shelf-link').href='#artifacts/'+current.id
      $('.memory-link').href=current.channel==='skill_demo'?'#memory':'#memory/'+current.id
      if(current.channel!=='skill_demo')$('#rail a[href="#memory"]').href='#memory/'+current.id
      $('#rail a[href="#artifacts"]').href='#artifacts/'+current.id
    }else{
      $('.shelf-link').href='#artifacts';$('.memory-link').href='#memory'
    }
  }
  renderThreads()
  connection()
}
function connection(){
  for(const el of document.querySelectorAll('.live')){
    el.innerHTML=online?icon('Settings2',15)+'运行设置':'<i></i>工作台已断开'
    el.title=online?'工作台已连接，AI 服务状态请在设置中查看':'工作台已断开'
    el.classList.toggle('bad',!online)
  }
}
function renderThreads(){
  const results=items.filter(i=>!i.archived&&(!filter||filter===i.state)&&match(i,query))
  const group=(name,list)=>list.length?`<section class="group"><h3>${name}</h3>${list.map(i=>{
    const alert=busy(i)||['decision','failed','cancelled'].includes(i.state)
    return `<a data-item="${i.id}" href="#item/${i.id}" class="thread" ${i.id===selected?'aria-current="page"':''} title="${esc(i.title)} · ${status[i.state]}">
      ${icon(glyph[i.icon]||'MessageCircle',16)}<span>${esc(i.title)}</span>${i.goal_state?`<small class="goal-short">${goalStatus[i.goal_state]}</small>`:alert?`<i class="dot ${i.state}" aria-label="${status[i.state]}"></i>`:''}</a>`
  }).join('')}</section>`:''
  const conversations=results.filter(i=>i.state!=='draft'&&!i.goal_state)
  const goals=results.filter(i=>i.goal_state)
  const files=results.filter(i=>i.state==='draft')
  $('#threads').innerHTML=(filter?`<button data-act="clearfilter" class="clearfilter">${status[filter]}${icon('X',13)}</button>`:'')+
    (group('长期目标',goals)+group('最近对话',conversations)+group('设计草案',files)||`<p class="muted">${filter||query?'没有匹配的事项':'新建的对话会出现在这里'}</p>`)+(desktop&&query.trim()?'<button class="search-all soft" data-act="search-all">'+icon('Search',14)+'查附件与操作记录</button>':'')
}
function match(i,q){return (i.title+' '+i.summary+' '+i.id).toLowerCase().includes(q.trim().toLowerCase())}
// One transient reader. Keep the thread, draft, open cards and pane preferences
// intact, including when an asynchronous journal lookup finishes after Back.
let reading=null
function leaveReader(restore=true){
  if(!reading)return
  const saved=reading
  reading=null
  document.body.classList.remove('activity-open')
  layout()
  renderInfo()
  if(saved.id!==selected)return
  if(saved.feed!=null&&$('.feed'))$('.feed').scrollTop=saved.feed
  if(saved.scroll!=null&&$('#conversation'))$('#conversation').scrollTop=saved.scroll
  if(!restore)return
  if(saved.fromDiscovery&&detail?.goal&&!panel.open){
    goalDiscovery()
    $('#goalDiscovery').scrollTop=saved.offset
    const links=[...document.querySelectorAll('#goalDiscovery [data-head]')]
    links.find(b=>Number(b.dataset.head)===saved.seq&&b.dataset.lines===saved.from.dataset.lines)?.focus({preventScroll:true})
  }else (saved.from.isConnected?saved.from:$('#openInfo'))?.focus({preventScroll:true})
}
function readerLines(sample,marks){
  const rows=sample.split('\n')
  if(rows.at(-1)==='')rows.pop()
  return rows.map((line,i)=>`<span class="reader-line${marks.includes(i+1)?' marked':''}"><small>${i+1}</small><span>${esc(line.replace(/\r$/,''))}</span></span>`).join('')
}
async function readEvidence(from,seq,lines=[]){
  const event=detail?.events.find(e=>e.seq===seq)
  if(!event||!['channel_sample','team_round'].includes(event.kind))return openInfo('trace',seq)
  if(reading)leaveReader(false)
  const saved=reading={id:selected,seq,from,run:from.closest('[data-run]')?.dataset.run,fromDiscovery:!!(panel.open&&$('#goalDiscovery')),
    offset:$('#goalDiscovery')?.scrollTop,scroll:$('#conversation')?.scrollTop,feed:$('.feed')?.scrollTop}
  if(panel.open)panel.close()
  if(!wide.matches)document.body.classList.add('activity-open')
  layout()
  aside.innerHTML=`<div class="reader-bar"><button data-act="goal-return">${icon('ChevronLeft',16)}${saved.fromDiscovery?'返回线索':'返回对话'}</button><small>记录 #${seq}</small></div><div class="feed reader-body"><p role="status">正在读取原文…</p></div>`
  aside.querySelector('button').focus({preventScroll:true})
  try{
    const data=event.detail??await request('event',{id:saved.id,seq})
    if(reading!==saved)return
    const body=aside.querySelector('.reader-body')
    const a=data.assessment
    const raw=event.kind==='channel_sample'
    const canAdd=saved.run&&activeNeed()?.run===saved.run
    const source=raw?readerLines(data.sample||'',lines):''
    body.innerHTML=`<details open id="event-${seq}" class="source-reader">
      <summary><strong>${esc(raw?data.label:'上次核对')}</strong>${icon('ChevronDown',15)}</summary>
      <small>${fmt(event.at,true)}${raw&&lines.length?' · 已标出相关行':''}</small>
      ${raw?`<pre data-loaded="1" tabindex="0" aria-label="原始材料">${source}</pre>`:
        `<p>${esc(data.issue)}</p><p>${esc(a?.why)}</p>${a?.quotes?.map(q=>`<blockquote>${esc(q)}</blockquote>`).join('')||''}<p>${esc(a?.verify)}</p>`}
      </details>
      ${canAdd?`<button class="soft reader-add" data-act="goal-supply" data-run="${esc(saved.run)}">补充材料 ${icon('ArrowUpRight',15)}</button>`:''}
      <details class="reader-json"><summary>完整操作记录 ${icon('ChevronDown',14)}</summary><pre></pre></details>`
    body.querySelector('.reader-json pre').textContent=JSON.stringify(data,null,2)
    const focus=body.querySelector('.marked')
    if(focus){
      const box=focus.parentElement
      box.scrollTop=Math.max(0,focus.getBoundingClientRect().top-box.getBoundingClientRect().top-box.clientHeight/4)
    }
  }catch(err){
    if(reading===saved)aside.querySelector('.reader-body').textContent=err.message
  }
}

// Do not turn an earlier need into a live prompt after an observation was
// withdrawn, a new submission arrived or a newer round failed.
function currentGoalRound(){
  const g=detail?.goal
  if(!g||g.state!=='active'||g.used>=g.budget||g.expires<=Date.now()||detail.item.archived)return
  const last=detail.events.findLast(e=>['goal_signal','goal_note','goal_unavailable','goal_outcome','channel_change','channel_sample','channel_error','decision'].includes(e.kind))
  if(last?.kind!=='goal_outcome'||last.detail.state!=='active')return
  return detail.events.findLast(e=>e.run===last.run&&e.kind==='team_round')
}
function activeRequest(last=currentGoalRound()){
  if(!last||!detail.goal.planCurrent)return
  const request=last.detail.sourceRequest
  const source=last.detail.capabilities?.available.channel.find(c=>c.id===request?.kind)
  if(!request||!source)return
  const action=source.state==='not_connected'?({inbox:'添加接收渠道',file:'选择文本文件',workspace:'接入本机统计'}[source.id]||'添加渠道'):
    source.state==='paused'?'管理已暂停渠道':source.id==='inbox'?'向已有渠道投递':'查看已有渠道'
  return {...request,action,run:last.run}
}
function activeNeed(last=currentGoalRound()){
  const a=last?.detail.assessment
  if(!['evidence','capability'].includes(a?.gap))return
  // Keep the historical card intact. A changed basis cannot supply live hints.
  const lookup=a.lookup
  if(!lookup)return {...a,run:last.run}
  const newer=detail.events.filter(e=>e.seq>last.seq)
  const items=lookup.items.filter(x=>{
    if(x.kind==='memory')return (!x.expires||x.expires>Date.now())&&!newer.some(e=>['memory_change','memory_check'].includes(e.kind))
    if(x.kind==='skill')return !newer.some(e=>e.kind==='skill_stop')
    return x.kind==='source'
  })
  const trial=lookup.trial&&!newer.some(e=>e.kind==='skill_stop'&&e.detail.origin===lookup.trial.origin)?lookup.trial:null
  return {...a,run:last.run,lookup:{...lookup,items,trial}}
}
function supplyMaterial(run){
  if(reading)leaveReader(false)
  const need=activeRequest()||activeNeed()
  const field=$('.dock form[data-form="goalNote"] textarea')
  if(!field||!run||need?.run!==run)return tip('目标已更新，请查看最新一轮')
  $('#conversation').scrollTop=$('#conversation').scrollHeight
  field.focus({preventScroll:true})
  field.scrollIntoView({block:'nearest'})
}

function layout(){
  document.body.classList.toggle('left-hidden',localStorage.getItem('mixwork-left')==='closed')
  const chat=view==='item'||view==='home'
  const right=chat&&wide.matches&&(!!reading||(localStorage.getItem('mixwork-right')??(desktop?'closed':'open'))==='open')
  document.body.classList.toggle('right-visible',right)
  if(!chat)document.body.classList.remove('activity-open')
  const shouldShow=right||document.body.classList.contains('activity-open')
  $('#left').inert=compact.matches&&!document.body.classList.contains('menu-open')
  aside.inert=!shouldShow
  const drawer=document.body.classList.contains('menu-open')||document.body.classList.contains('activity-open')
  page.inert=drawer
  if(document.body.classList.contains('activity-open'))$('#left').inert=true
  const toggle=$('#openInfo')
  if(toggle){
    toggle.setAttribute('aria-expanded',String(shouldShow))
    toggle.title=shouldShow?'收起信息栏':'打开信息栏'
    toggle.setAttribute('aria-label',toggle.title)
  }
  resizeInput($('.composer textarea'))
}
function dismiss(){
  if(reading)leaveReader(false)
  document.body.classList.remove('menu-open','activity-open')
  layout()
}
function openInfo(next='trace',seq){
  dismiss()
  tab=next
  if(wide.matches)localStorage.setItem('mixwork-right','open')
  else document.body.classList.add('activity-open')
  layout()
  renderInfo(seq)
  if(!wide.matches)aside.querySelector('[data-tab=content]')?.focus()
}
function hideInfo(){
  if(wide.matches)localStorage.setItem('mixwork-right','closed')
  if(selected&&location.hash.includes('/event/'))history.replaceState(null,'','#item/'+selected)
  dismiss()
  $('#openInfo')?.focus()
}
function toggleLibrary(force=false){
  dismiss()
  if(compact.matches)document.body.classList.add('menu-open')
  else localStorage.setItem('mixwork-left',force||document.body.classList.contains('left-hidden')?'open':'closed')
  layout()
  if(force||compact.matches)$('#lookup').focus()
}
function top(title,actions=''){
  const isChat=view==='home'||view==='item'
  return `<header class="workspace-top">
    ${btn('library','切换对话列表','PanelLeft')}
    <h1 title="${esc(title)}">${esc(title)}</h1>
    ${actions}
    ${isChat?`<button type="button" class="iconbtn" id="openInfo" data-tab="trace" aria-controls="inspector" aria-label="打开信息栏">${icon('PanelRight',19)}</button>`:''}
  </header>`
}
function modelOptions(){
  const prompt=provider?'':'<option value="" disabled selected>请选择服务</option>'
  return prompt+models.map(p=>{
    const note=p.enabled===false?'已停用':!p.available?'不可用':p.structured===false?'仅对话':''
    return `<option value="${esc(p.id)}" ${provider===p.id?'selected':''} ${availableModel(p)?'':'disabled'}>${esc(p.label)}${note?' · '+note:''}</option>`
  }).join('')
}
const modelLabel=()=>provider?selectedName(provider):'选择服务'
function modelSelect(){
  if(!models.some(availableModel))return `<button type="button" class="picker" data-act="settings">${icon('Settings2',16)}设置服务</button>`
  return `<span class="picker">${icon('SquareTerminal',16)}<span class="chosen">${esc(modelLabel())}</span>${icon('ChevronDown',13)}<select aria-label="选择分析方式" data-model>${modelOptions()}</select></span>`
}
// Explicitly scoped to one submission. Normal chat keeps its one-call path.
const collaboration=new Set()
const teamStates={trial:'试用',retained:'长期跟进',sleeping:'休眠',retired:'退出'}
const teamTools={input:'原始输入',decisions:'人工裁决',results:'历史答复',...Object.fromEntries(Array.from({length:8},(_,i)=>['source'+(i+1),'本批来源 '+(i+1)]))}
const teamSkills={clarify:'澄清假设',challenge:'寻找反例',compare:'对照方案',verify:'验证结果'}
function teamHint(){
  return `<div class="team-options"><span>仅本轮 · 0–3 位成员，最多调用 AI 6 次，可能产生费用。</span>${reviewerPicker(provider,'teamReviewer')}</div><div class="review-scope"></div>`
}
const teamTitle=()=>!provider?'请先选择支持协作的服务':canCollaborate()?'本轮由系统按需组建成员，最多调用 AI 6 次':'当前服务仅支持普通对话，请切换到支持结构化输出的服务'
function updateTeamButton(reviewer){
  const form=$('.composer'),button=form?.querySelector('[data-act=team]')
  if(!button)return
  button.disabled=!canCollaborate()
  button.title=teamTitle()
  const enabled=!button.disabled&&collaboration.has(form.dataset.scope)
  button.setAttribute('aria-pressed',String(enabled))
  const hint=$('.team-hint')
  hint.hidden=!enabled
  hint.innerHTML=enabled?teamHint():''
  const picker=$('#teamReviewer')
  if(reviewer&&picker&&[...picker.options].some(o=>o.value===reviewer)){
    picker.value=reviewer
    $('.review-scope').textContent=reviewScope(reviewer)
  }
}
const learningOutcomes={
  useful:'新证据获认可',miss:'本次贡献未获认可',duplicate:'重复证据，不计入经验',context:'背景材料，不计入经验'
}
function bindingInfo(report,item){
  const {selection:s,experience:clue,task:t}=report
  if(!s)return `<small>${teamTools[t.tool]} · ${teamSkills[t.skill]}${report.prior?' · 延续记录 #'+report.prior:''}</small>`
  const pair=p=>`${teamSkills[p.skill]} · ${teamTools[p.tool]}`
  const summary=s.stats.total?`此前 ${s.stats.total} 次核对中，${s.stats.useful} 次贡献获认可`:''
  const adjustment=s.changed?`<div class="binding-change">${icon('GitFork',14)}<b>改用备选</b> <span>${pair(s.initial)}</span> → <strong>${pair(t)}</strong></div>`:
    `<div class="binding-method">${icon('Cable',14)}${pair(t)}</div>`
  const reason=[s.changed||s.stats.total||s.before.total?s.reason:'',summary].filter(Boolean).join('。')
  return `<div class="binding-info">${adjustment}
    ${reason?`<p>${esc(reason)}</p>`:''}
    ${clue?`<p class="learning-clue"><a href="#item/${item}/event/${clue.evidence}">${icon('History',13)}第 ${clue.round} 轮线索 ${icon('ArrowUpRight',12)}</a> ${esc(clue.check)}</p>`:''}
  </div>`
}
function learningSummary(reports){
  const changed=reports.filter(r=>r.selection?.changed).length
  const reused=reports.filter(r=>r.experience).length
  const learned=reports.filter(r=>r.learning==='useful').length
  if(changed)return ` · ${changed} 人改用备选`
  if(reused)return ` · 复用 ${reused} 条线索`
  return learned?` · 新增 ${learned} 条经验`:''
}
const skillActions={access_reused:'沿用原裁决',created:'开始试用',tested:'盲测通过',activated:'已启用',used:'已应用',held:'等待新证据',withdrawn:'已撤回',revised:'修订后试用',expired:'已失效',requested:'等待裁决',rejected:'提议未采纳'}
const skillPart={pair:'两份清单',input:'当前输入',sample:'文件内容',note:'补充材料'}
function skillRule(rule){
  if(rule.field)return `<span>字段</span> <b>${esc(rule.field)}</b> <span>等于</span> <b>${esc(rule.all[0])}</b>`
  return `<span>同时包含</span> ${rule.all.map(term=>`<b>${esc(term)}</b>`).join(' ')} <span>排除</span> ${rule.except.map(term=>`<b>${esc(term)}</b>`).join(' ')}`
}
function skillChanges(e){
  const events=e.detail.skillEvents||[]
  if(!events.length)return ''
  const lines=arr=>!Array.isArray(arr)?'无有效标注':arr.length?'第 '+arr.map(esc).join('、')+' 行':'无匹配行'
  const link=(n,label)=>`<a href="#item/${e.item||selected}/event/${n}">${label} ${icon('ArrowUpRight',12)}</a>`
  return events.map(s=>{
    const warning=['withdrawn','expired','rejected','requested'].includes(s.action)
    const live=['activated','used'].includes(s.action)
    const test=s.test
    return `<section class="skill-change ${warning?'warn':''}" data-skill="${esc(s.action)}">
      <div class="skill-heading">${icon(warning?'CircleAlert':'Sprout',15)}<strong>${esc(s.name||(s.action==='access_reused'?'接入申请':'能力提议'))}</strong><span>${skillActions[s.action]}</span>
      ${(s.rule||s.part==='pair')&&!warning?`<small>盲测 ${s.passed} / ${s.required}</small>`:''}</div>
      ${s.rule?`<div class="skill-rule">${skillRule(s.rule)}</div>`:''}
      <p>${esc(s.reason)}</p>
      ${s.decision?`<div class="skill-links">${link(s.decision,'查看原裁决')}</div>`:''}
      ${s.cases?`<p>正例${lines([].concat(s.hit))}，反例${lines([].concat(s.miss))}。通过 ${s.cases.length} 个生成样本${s.replayed?'和 '+s.replayed+' 个旧样本':''}的回放。</p>`:''}
      ${test&&!test.unreadable?`<p class="skill-test">规则　${lines(test.actual)}　 ·　 独立核对　${lines(test.expected)}</p>`:''}
      ${s.origin?`<div class="skill-links">${link(s.origin,'第 '+s.created+' 轮原文')}${link(e.seq,'验证记录')}${(live||!warning)?'<button data-act="skill-info">查看技能库</button>':''}</div>`:''}
    </section>`
  }).join('')
}
function skillShelf(){
  if(!desktop||!detail)return ''
  const {item,events}=detail
  const seen=new Set(),cards=[]
  for(let i=events.length-1;i>=0;i--){
    const e=events[i]
    if(e.kind==='decision')break
    if(e.kind!=='team_round'&&e.kind!=='skill_stop')continue
    const actor=e.kind==='team_round'?e.actor:e.detail.provider
    if(seen.has(actor))continue
    seen.add(actor)
    const lib=e.detail.library,pair=lib?.pairing
    const entries=[...(lib?.entries||[])]
    if(pair&&!pair.stopped)entries.push({...pair,reusable:!!e.detail.reconciliation?.recipe,part:'pair',skill:'compare',
      name:`按${pair.key}核对${pair.field}`,passed:pair.training.length-1})
    for(const s of entries){
      if(detail.skillOrigins&&!detail.skillOrigins.includes(s.origin))continue
      cards.push(`<div class="skill-entry">
        <div class="skill-heading"><strong>${esc(s.name)}</strong><span>${s.passed===2?'已启用':'试用 '+s.passed+' / 2'}</span></div>
        <small>${pairOrigin(s)}${esc(selectedName(actor))} · ${skillPart[s.part]} · ${teamSkills[s.skill]}</small>
        <div class="skill-rule">${s.part==='pair'?'只核对完整编号和字段原文，缺项或差异须查证':skillRule(s.rule)}</div>
        <div class="skill-links"><a href="#item/${item.id}/event/${s.origin}">第 ${s.created} 轮原文 ${icon('ArrowUpRight',12)}</a>
        ${item.archived||busy(item)?'':`<button data-act="skill-stop" data-reusable="${!!s.reusable}" data-revision="${e.seq}" data-origin="${s.origin}" data-actor="${esc(actor)}" data-name="${esc(s.name)}">停用</button>`}</div>
      </div>`)
    }
  }
  if(!cards.length)return ''
  return `<section class="skill-shelf"><h3>${icon('Layers',16)} 本事项技能库 <small>${cards.length}</small><a href="#abilities/${esc(item.id)}">全部能力</a></h3>${cards.join('')}<small>只核对已有材料。两次盲测通过后启用，结果不符时自动撤回。</small></section>`
}
function pairOrigin(s){
  if(s.borrowed)return '借用方法，本目标独立验证 · '
  return s.reusable?'其他目标可借用方法，不共享清单 · ':''
}
function stopSkill(d){
  const {actor,origin,revision,name}=d,id=d.item||selected
  panel.innerHTML=`<div class="ptop"><h2>停用「${esc(name)}」</h2>${btn('close','关闭','X')}</div>
    <div class="settingsbody"><p>本事项将停止使用这个版本，已有答复和验证记录会保留。${d.reusable==='true'?'此版本将不再推荐给其他目标。其他目标已独立验证的技能仍可使用。':'其他事项不受影响。'}</p>
    <div class="row"><button data-act="close" class="soft">取消</button><button id="stopSkill" class="primary">确认停用</button></div></div>`
  const confirm=$('#stopSkill')
  confirm.onclick=async()=>{
    confirm.disabled=true
    try{
      await request('skill_stop',{id,provider:actor,origin:Number(origin),revision:Number(revision)})
      panel.close();tip('已停用，历史记录仍可查看')
      await refresh(true)
    }catch(err){confirm.disabled=false;tip(err.message)}
  }
  panel.showModal()
}
function organizationSummary(d){
  const o=d.organization
  if(!o)return ''
  const route=o.cross?'交叉复核 · '+selectedName(o.reviewer):d.check?(d.demo?'本地复核':'原服务复核'):'直接答复'
  const changes=o.changes.map(c=>`<span><b>${esc(c.key)}</b> ${c.reassigned?'改派 · ':''}${c.from==='new'?'新加入':teamStates[c.from]} → ${teamStates[c.to]}</span>`).join('')
  const steps=[o.initial?'召集 '+o.initial+' 位':'无需组队',o.reserve?(o.activated?'补位 · ':'未启用 · ')+o.reserve:'',route].filter(Boolean)
  return `<div class="organization">
    <div class="organization-flow">${steps.map(s=>`<span>${esc(s)}</span>`).join(icon('ChevronRight',13))}</div>
    ${o.signals.length?`<p>${esc(o.signals.join('，'))}</p>`:o.authorized?'<p>未触发交叉复核，没有调用第二个服务。</p>':''}
    ${changes?`<div class="seat-changes">${changes}</div>`:''}
  </div>`
}
// Show the basis of the match on demand and keep the conversation in place.
function goalLookup(lookup,expanded=false){
  if(!lookup)return ''
  const scope=[[lookup.channels,'个渠道'],[lookup.memories,'条记忆'],[lookup.skills,'项技能']]
    .filter(([n])=>n>0).map(([n,unit])=>esc(n)+' '+unit).join('、')
  const rows=(lookup.cited?[lookup.cited,...lookup.items]:lookup.items).map(x=>{
    const match=expanded&&x.term?`<small>匹配「${esc(x.term)}」</small>`:''
    if(x.kind==='source'){
      return `<li><button type="button" class="lookup-source" data-act="goal-source" data-head="${esc(x.head)}" data-lines="${esc(JSON.stringify(x.lines))}">
        ${icon('FileText',14)}<span>${x.via==='reference'?'同编号 '+esc(x.term)+' · ':x===lookup.cited?'答复提及 · ':''}${esc(x.label)} · 第 ${esc(x.lines.join('、'))} 行</span>${icon('ArrowUpRight',14)}
      </button>${match}${expanded?`<p>${esc(x.quote)}</p>`:''}</li>`
    }
    if(x.kind==='memory'){
      const expiry=x.expires?` · 当时有效期至 ${fmt(x.expires,true)}`:''
      const title=`${icon('BookOpen',14)}<span>${x.memoryKind==='rule'?'当轮规则':'当轮记忆'} · ${esc(x.subject)}${x.reviewSoon?'（临近复核）':''}</span>`
      const text=`<p>${esc(x.value)}</p><small>仅供回查${expiry}</small>`
      return `<li class="lookup-memory">${expanded?title+match+text:`<details><summary>${title}${icon('ChevronDown',14)}</summary>${text}</details>`}</li>`
    }
    if(x.kind==='skill'){
      const result=x.lines.length?'选中第 '+esc(x.lines.join('、'))+' 行':'未选中行'
      return `<li class="lookup-skill">${icon('Sprout',14)}<span>当轮技能 · ${esc(x.name)}</span>
        ${expanded?`<p>${esc(x.focus)}</p><small>与独立核对一致 · ${result}</small>`:''}</li>`
    }
    return ''
  }).join('')
  const progress={created:'已从正反例提炼，等待两批新材料验证',tested:'首次盲测通过，还需一批新材料',activated:'两次盲测通过，下次核对时可用'}
  const trial=lookup.trial?`<p class="lookup-trial">${icon('Sprout',14)}<span>「${esc(lookup.trial.name)}」${progress[lookup.trial.action]||progress.created}。${expanded?'':`<a href="#abilities/${esc(selected)}">查看技能</a>`}</span></p>`:''
  const status=lookup.cited?'可回查答复原文，仍需核实':rows?(lookup.reviewed?'相关线索，仍需核实':'本地匹配，仍需核实'):trial?'正在验证筛选方法':'暂无可展示的线索'
  return `<section class="goal-lookup"><small>${scope?'已查 '+scope+' · ':''}${status}</small>${rows?`<ul>${rows}</ul>`:''}${trial}</section>`
}
function prioritySummary(e){
  const {assessment:a,followup:f}=e.detail
  if(!a&&!f)return ''
  const kinds={conflict:'同一字段出现不同值',pending:'待办尚未勾选',duplicate:'相同文本重复出现',semantic:'从原文发现的疑点'}
  const link=(seq,text)=>`<a data-reader="${esc(seq)}" data-lines="${esc(JSON.stringify(seq===a?.head?a.lines:[]))}" href="#item/${esc(e.item||selected)}/event/${esc(seq)}">${text} #${esc(seq)} ${icon('ArrowUpRight',12)}</a>`
  const previous=f?`<section class="priority-followup">
    <b>上次线索 · ${kinds[f.kind]||'待核对'}</b>
    <p>${esc(f.label)}中${f.kind==='semantic'?(f.state==='present'?'仍有上次引用的原文，业务状态还需核实。':'未再出现上次引用的原文，改写或删除都可能导致这一变化。'):(f.state==='present'?'仍有这条线索。':'未再出现这条线索，仍需核实问题是否解决。')}</p>
    <div>${link(f.prior,'上次核对')}${link(f.head,'当前原文')}</div>
  </section>`:''
  if(!a)return previous
  const need={evidence:'还缺证据',capability:'能力缺口'}[a.gap]
  return `${previous}<section class="team-priority" data-run="${esc(e.run)}">
    <header><b>本轮优先核对 · ${kinds[a.kind]||'待核对'}</b><small>建议方法 · ${teamSkills[a.method]||'核对原文'}</small></header>
    <p>${esc(a.why)}</p>
    <div class="priority-source">
      ${a.quotes.map((text,i)=>`<p><small>第 ${esc(a.lines[i])} 行</small><span>${esc(text)}</span></p>`).join('')}
      <footer><span>${esc(a.label)}</span>${link(a.head,'查看原始记录')}</footer>
    </div>
    <dl>
      ${need&&a.need?`<dt>${need}</dt><dd>${esc(a.need)}</dd>`:''}
      <dt>后续验收</dt><dd>${esc(a.verify)}</dd>
    </dl>
    ${goalLookup(a.lookup,true)}
    ${a.gap==='evidence'?'<small class="priority-caution">这是核对建议。凭证不全时，实际结果和责任仍待核实。</small>':''}
  </section>`
}

function repairSummary({repair,calls}){
  if(!repair)return ''
  const subject={
    plan_format:'规划格式',plan_scope:'议题与验收标准',direct_answer:'补充答复',
    member_quote:'成员引文',row_coverage:'清单行号',citation:'引文与行号',
    evidence:'证据表述',format:'答复格式',review_format:'复核格式'
  }[repair.kind]
  return `<section class="team-repair"><b>自动修正 · ${esc(subject||'本轮答复')}</b>
    <p>${esc(repair.reason)}</p>
    <small>本轮共调用 ${esc(calls)} 次，${repair.extraCalls?`其中自动修正占 ${esc(repair.extraCalls)} 次`:'本机修正未额外调用模型'}。</small>
  </section>`
}

function capabilitySummary({capabilities,sourceRequest}){
  if(!capabilities)return ''
  const {available,used}=capabilities
  const names={verify:'验收',compare:'比较',challenge:'反证',clarify:'澄清',primary:'主服务',review:'交叉复核'}
  const states={ready:'已接入',waiting:'待接收或检查',paused:'已暂停',not_connected:'未接入',full:'已达上限'}
  const groups=['cli','tool','method','learned']
  const labels=enabled=>groups.flatMap(group=>available[group].filter(c=>used.includes(group+'.'+c.id)===enabled)
    .map(c=>esc(names[c.id]||c.label))).join('、')
  const source=available.channel.find(c=>c.id===sourceRequest?.kind)
  return `<div class="round-capabilities">
    <p><b>实际使用</b>　${labels(true)}</p>
    <p>可用但未使用　${labels(false)||'无'}</p>
    <p>本轮渠道　${available.channel.map(c=>esc(c.label)+'（'+esc(states[c.state])+'）').join('、')}</p>
    ${source?`<p>建议通过${esc(source.label)}补充${esc(sourceRequest.need)}，用于${esc(sourceRequest.purpose)}。本轮未变更渠道。</p>`:''}
  </div>`
}

function teamSummary(e,goalRound){
  const d=e.detail
  const owner=d.owner?esc(d.owner)+' 负责答复':'直接答复'
  const label=m=>`<small class="seat seat-${esc(m.status)}">${teamStates[m.status]}</small>`
  const members=d.reports.map(r=>{
    const t=r.task,o=r.opinion,m=d.roster.find(m=>m.key===t.key)
    return `<div class="team-report"><div class="team-name">${icon('CircleDot',15)}<b>${esc(t.key)}</b>${d.owner===t.key?'<em>负责人</em>':r.reserve?'<em>独立补位</em>':''}${label(m)}</div>
      <p>${esc(t.focus)}</p>
      ${bindingInfo(r,e.item||selected)}
      <p class="finding">${esc(o.finding)}</p>
      ${o.dissent?`<p class="dissent"><b>保留意见</b>　${esc(o.dissent)}</p>`:''}
      <a href="#item/${e.item||selected}/event/${r.evidence}" class="team-proof">${icon('FileText',14)}<span>${esc(o.quote)}</span> #${r.evidence} ${icon('ChevronRight',13)}</a>
      ${r.learning?`<div class="learning-result">${icon('Sprout',14)}${learningOutcomes[r.learning]}${m.credits?`<span>累计贡献 ${m.credits} 次</span>`:''}</div>`:''}
      <small>${r.reserve?'补位核查，不参与本轮表决':(d.voters.includes(t.key)?'提名 ':'建议 ')+esc(o.nominate)}　·　${esc(m.reason)}</small>
      ${m.note&&m.note!==d.next?`<p class="team-note">下次关注　${esc(m.note)}</p>`:''}
    </div>`
  }).join('')
  const resting=d.roster.filter(m=>!d.reports.some(r=>r.task.key===m.key)).map(m=>
    `<div class="team-rest"><b>${esc(m.key)}</b>${label(m)}<small>${esc(m.reason)}</small></div>`).join('')
  const direct=!d.reports.length&&!d.repair&&!d.organization?.cross&&!d.skillEvents?.length
  return `<details class="team-card${direct?' direct':''}" id="team-${e.seq}"><summary>
    <span class="team-icon">${icon('Network',18)}</span><div><strong>第 ${esc(goalRound??d.round)} 轮协作 · ${owner}${d.repair?'<span class="repair-badge">已自动修正</span>':''}</strong>
    <small>${d.reports.length?d.reports.length+' 位成员　·　':''}${d.demo?'旧版记录，未调用模型':d.organization?.cross?'共调用 '+d.calls+' 次 · 交叉复核':esc(selectedName(e.actor))+' 调用 '+d.calls+' 次'}${d.check?'　·　已复核':''}${d.skillEvents?.length?" · 技能"+skillActions[d.skillEvents.at(-1).action]:learningSummary(d.reports)}</small></div>${icon('ChevronDown',16)}</summary>
    <div class="team-body">
      ${repairSummary(d)}${capabilitySummary(d)}
      ${d.issue?`<p><b>议题</b>　${esc(d.issue)}</p><p class="team-reason">验收标准　${esc(d.criterion)}</p>`:''}${prioritySummary(e)}<p class="team-reason">${esc(d.reason)}</p>${organizationSummary(d)}${skillChanges(e)}${members}${resting}
      ${d.check?`<div class="team-review"><b>${icon('CircleCheck',15)}复核结论</b><p>${esc(d.check.reason)}</p></div>`:''}
      ${d.next?`<p class="team-next">下次关注　${esc(d.next)}</p>`:''}
      ${d.handoff.map(h=>`<p class="team-next">已移交　${esc(h.note)}</p>`).join('')}
      ${d.autonomous?`<small>验收引文　${esc(d.check?.proof)}</small>`:'<small>收到下一次协作输入后重新判断，不会自行追加调用。</small>'}
    </div></details>`
}


function composer(id){
  const key=id?'reply':'home',scope=id||'home'
  const team=canCollaborate()&&collaboration.has(scope)
  return `${desktop?`<div role="status" class="team-hint" ${team?'':'hidden'}>${team?teamHint():''}</div>`:''}<form class="composer chat-input" data-form="${key}" data-scope="${scope}">
    ${filesUI.markup(scope)}
    <textarea name="input" rows="1" maxlength="20000" placeholder="${id?'继续讨论…':'写下你的想法，或把文件拖到这里…'}" aria-label="${id?'继续讨论':'输入想法'}">${esc(drafts.get(scope))}</textarea>
    ${desktop?`<button type="button" class="team-toggle" data-act="team" aria-pressed="${team}" title="${teamTitle()}" ${canCollaborate()?'':'disabled'}>${icon('Network',16)}自主协作</button>`:''}${modelSelect()}<button type="submit" class="primary send" title="发送 · Enter 发送，Shift + Enter 换行" aria-label="${id?'发送':'提交想法'}">${icon('ArrowUp',20)}</button></form>`
}
function resizeInput(area){
  if(!area)return
  area.style.height='auto'
  area.style.height=area.scrollHeight+'px'
  const button=area.form.querySelector('.primary')
  const reuse=area.form.closest('.dock')?.querySelector('[data-act="reuse-last"]')
  if(reuse){
    const files=filesUI.entries(area.form.dataset.scope),last=recentFiles()
    reuse.disabled=last.every(f=>files.some(x=>f.name===x.name&&f.text===x.text))
    reuse.textContent=reuse.disabled?'已添加到本轮':'带上上次 '+last.length+' 份附件'
  }
  const blocked=area.form.classList.contains('chat-input')?filesUI.update(area.form):!area.value.trim()
  button.disabled=blocked||pending.has(area.form.dataset.scope)||busy(detail?.item)
}
function fillDraft(text){
  const a=$('.composer textarea')
  if(!a)return
  if(text.length>a.maxLength)return tip('插入后超出 20000 字限制，已保留当前内容')
  a.value=text;drafts.set(a.form.dataset.scope,text);resizeInput(a);a.focus()
  a.setSelectionRange(text.length,text.length)
}
function home(){
  document.title='新对话 · MixWork'
  page.innerHTML=top('新对话')+`<div class="canvas home-entry">
    <div class="welcome"><div class="scenery"></div>
      <div class="welcome-title"><span>MixWork</span><h2>今天，想推进什么？</h2></div>
      <div class="prompts home-prompts">${filePrompts.map(([symbol,label],j)=>`<button data-file-prompt="${j}">${icon(symbol,16)}${label}</button>`).join('')}${prompts.map(([symbol,label],j)=>`<button data-prompt="${j}">${icon(symbol,16)}${label}</button>`).join('')}${desktop?`<button data-act="goal-track" title="带着当前想法新建长期目标">${icon('Orbit',16)}持续跟进</button>`:''}</div>
    </div><div class="dock">${composer(null)}</div></div>`
  resizeInput($('.composer textarea'))
  if(!compact.matches)$('.composer textarea').focus({preventScroll:true})
}
function documentView(text){
  const inline=x=>esc(x).replace(/\[([^\]]+)\]\([^)]+\)/g,'$1').replace(/\*\*(.+?)\*\*/g,'<strong>$1</strong>')
  return text.split(/\n\n+/).map(block=>{
    if(block.startsWith('|')){
      const rows=block.trim().split('\n').filter((_,i)=>i!==1)
      return '<div class="tablewrap"><table>'+rows.map(row=>'<tr>'+row.split('|').slice(1,-1).map(c=>'<td>'+inline(c)+'</td>').join('')+'</tr>').join('')+'</table></div>'
    }
    if(block.startsWith('#'))return '<h3>'+inline(block.replace(/^#+ /,''))+'</h3>'
    return '<p>'+inline(block)+'</p>'
  }).join('')
}
panel.addEventListener('cancel',e=>{
  if(panel.querySelector('.location-manager[aria-busy=true]'))e.preventDefault()
})
panel.addEventListener('click',e=>{
  if(panel.querySelector('.location-manager[aria-busy=true]'))return
  if(e.target!==panel)return
  const r=panel.getBoundingClientRect()
  if(e.clientX<r.left||e.clientX>r.right||e.clientY<r.top||e.clientY>r.bottom)panel.close()
})
// Folder names are resolved by the service, never by joining web input to a path.
let workspaceLocation=null
const moves={
  default:['使用默认目录','使用此目录'],
  open:['选择文件夹','打开工作区'],
  migrate:['迁移','迁移并切换'],
  backup:['备份','创建备份'],
  restore:['恢复备份','恢复并切换']
}
const moveButton=(key,label=moves[key][0],cls='soft')=>
  `<button type="button" class="${cls}" data-move="${key}">${label}</button>`
function firstWorkspace(state){
  document.body.classList.add('choosing-workspace')
  page.innerHTML=`<section class="location-start"><img src="/mark.svg" width="44" alt="MixWork">
    <h1>${state.error?'重新选择工作目录':'你的工作目录'}</h1>
    <p>${state.error?esc(state.error):'对话、记忆和长期目标都保存在本机。可以直接开始，或打开已有工作区。'}</p>
    <div class="location-manager">
      <div class="location-options">
        <div class="location-default"><small>默认位置</small><div class="storage-path">${esc(state.home)}</div></div>
        <div class="storage-actions">${state.error?'<button class="primary" type="button" data-location-retry>重试</button>':moveButton('default','使用默认目录','primary')}
          ${moveButton('open')}${moveButton('restore')}</div>
        <small>请选择空文件夹或已有工作区。之后可在「运行设置」中更改。</small>
      </div><div class="location-review"></div><div class="storage-error" role="alert"></div>
    </div></section>`
  bindMoves(page.querySelector('.location-manager'))
}
function moveControls(){
  if(!workspaceLocation)return ''
  return `<div class="location-manager">
    <div class="location-options">
      <div class="storage-actions">${moveButton('open','切换目录')}${moveButton('migrate')}${moveButton('backup')}${moveButton('restore')}</div>
      <small>切换可打开已有工作区或空目录。迁移会复制数据并保留原件。操作前请暂停长期目标、关闭值守并等待任务完成。</small>
    </div><div class="location-review"></div><div class="storage-error" role="alert"></div>
  </div>`
}
function bindMoves(box){
  if(!box)return
  const options=box.querySelector('.location-options'),review=box.querySelector('.location-review')
  const message=box.querySelector('.storage-error')
  const reset=()=>{options.hidden=false;review.replaceChildren();message.textContent=''}
  let working=false,plan
  function busyMove(value){
    working=value
    box.setAttribute('aria-busy',String(value))
    for(const el of (box.closest('dialog')||box).querySelectorAll('button,input,summary')){
      if(value&&!el.disabled){el.disabled=true;el.dataset.moving='1'}
      if(!value&&el.dataset.moving){el.disabled=false;delete el.dataset.moving}
    }
  }
  async function apply(){
    const backup=plan.action==='backup'
    review.innerHTML=`<p role="status">${backup?'正在复制并校验备份…':'正在检查并打开工作区…'} 请保持窗口打开。</p>`
    options.hidden=true
    const result=await desktop.core.invoke('location_apply',{token:plan.token})
    if(backup){
      reset()
      review.innerHTML=`<p role="status">备份已保存并校验</p><div class="storage-path">${esc(result.saved)}</div>`
    }else{
      if(workspaceLocation.active)localStorage.setItem('mixwork-model','')
      history.replaceState(null,'','#home')
      location.reload()
    }
  }
  box.onclick=async e=>{
    const button=e.target.closest('button')
    if(!button||working)return
    e.stopPropagation()
    if(button.hasAttribute('data-location-retry'))return location.reload()
    if(button.hasAttribute('data-move-back'))return reset()
    const action=button.dataset.move
    message.textContent=''
    busyMove(true)
    try{
      if(button.hasAttribute('data-move-confirm'))return await apply()
      if(!action)return
      if(pending.size)throw Error('请等待本次提交完成。')
      review.replaceChildren()
      plan=await desktop.core.invoke('location_plan',{action})
      if(!plan||!box.isConnected)return
      if(action==='default'&&!plan.existing)return await apply()
      options.hidden=true
      const note=({
        open:plan.existing?'此工作区可能包含已授权的 CLI 命令，请只打开可信目录。':'将在这个空文件夹中创建工作区。原工作区会保留。',
        default:'将打开默认位置的已有记录。',
        backup:'备份含原始对话、附件、资料和模型服务配置，未加密。请保存在私有位置。临时文件和外部来源文件不包含在内。',
        migrate:'复制数据库、模型配置和受管资料后切换。原目录保留，外部观察路径保持原样。',
        restore:'校验备份后恢复到新目录，原工作区和备份都会保留。备份含 CLI 配置，只恢复可信来源。'
      })[action]
      const unsaved=action!=='backup'&&([...drafts.values()].some(v=>v?.trim())||filesUI.hasDraft())
      review.innerHTML=`<strong>${action==='open'&&!plan.existing?'创建工作区':moves[action][1]}</strong>
        ${plan.source?`<small>${action==='restore'?'备份来源':'当前工作区'}</small><div class="storage-path">${esc(plan.source)}</div>`:''}
        <small>${action==='backup'?'保存位置':'工作目录'}</small><div class="storage-path">${esc(plan.target)}</div>
        <p>${note}</p>
        ${unsaved?'<p class="storage-error">切换会清除未发送的草稿和待发附件。可先取消并保存。</p>':''}
        <div class="storage-actions"><button type="button" class="soft" data-move-back>取消</button>
          <button type="button" class="primary" data-move-confirm>${unsaved?'放弃草稿并切换':action==='open'&&!plan.existing?'创建并打开':moves[action][1]}</button></div>`
      review.querySelector('[data-move-back]').focus()
    }catch(e){reset();message.textContent=String(e?.message||e)}
    finally{busyMove(false)}
  }
}

function storageButton(folder,label){
  return `<button type="button" class="soft" data-folder="${folder}">${label}${icon('ArrowUpRight',14)}</button>`
}
function drawStorage(box,s){
  const links=s.local?storageButton('artifacts','成果')+storageButton('archives','归档')+storageButton('logs','日志'):''
  box.innerHTML=`<div class="storage-path">${esc(s.root)}</div>
    <div class="storage-actions">${storageButton('root','打开目录')}${storageButton('knowledge','资料库')}</div>
    <small>数据库留在原位。资料库用于存放参考文件，只有手动添加或授权的内容才会进入分析。</small>
    ${moveControls()}
    <label class="storage-choice"><input type="checkbox" id="localExports" ${s.local?'checked':''} ${s.error?'disabled':''}>将手动导出保存到工作目录</label>
    <small>${s.error?esc(s.error):s.local?'成果文件存入 Artifacts，事项记录存入 Archives，全部记录存入 Logs。':'当前导出到系统下载目录。切换位置不会移动已有文件。'}</small>
    ${links?`<div class="storage-actions">${links}</div>`:''}
    <small>模型临时文件 · ${s.temp?'Temp 下按次创建，正常结束后清理。无法写入时使用系统临时目录。':'工作目录中的 Temp 不可用，将使用系统临时目录。'}</small>
    <div class="storage-error" role="alert"></div>`
  bindMoves(box.querySelector('.location-manager'))
  const toggle=box.querySelector('#localExports')
  toggle.onchange=async()=>{
    toggle.disabled=true
    try{
      const next=await request('storage_exports',{enabled:toggle.checked})
      if(box.isConnected)drawStorage(box,next)
    }catch(e){
      toggle.checked=!!s.local
      toggle.disabled=false
      box.querySelector('.storage-error').textContent=e.message
    }
  }
}
function bindStorage(){
  const section=$('#storageSettings')
  if(!section)return
  section.ontoggle=async()=>{
    if(!section.open)return
    const content=section.querySelector('.storage-body')
    try{
      const state=await request('storage_info')
      if(section.isConnected)drawStorage(content,state)
    }catch(e){content.textContent=e.message}
  }
}
function serviceDetail(p){
  if(p.detail==='已检测到命令，登录状态未验证')return '已找到程序，尚未验证登录状态'
  if(p.detail==='未检测到可执行命令')return '在本机找不到程序'
  return p.detail
}
function settings(notice=''){
  panel.innerHTML=`<div class="ptop"><h2>运行设置</h2>${btn('close','关闭','X')}</div>
    <div class="settingsbody"><div class="provider-toolbar"><h3>默认分析方式</h3>
      <button type="button" class="soft" data-act="providers-refresh" title="重新读取服务配置">刷新服务</button>${desktop?'<button class="soft" data-act="provider-manage">管理模型服务</button>':''}</div>
    ${notice||!provider?`<p role="status" class="service-required">${esc(notice||(models.some(availableModel)?'请选择要使用的服务。':desktop?'尚无可用服务，请在「管理模型服务」中添加 CLI，或安装并登录下方程序后重新打开工作台。':'尚无可用服务，请配置 CLI 后重启本地服务。'))}</p>`:''}
    <p>消息、附件文字和相关上下文会发送给所选服务，可能产生费用。</p>
    ${models.map(p=>`<label class="provider">${icon('Terminal',20)}<span><strong>${esc(p.label)}</strong><small>${p.fromFile?'配置文件 · ':''}${esc(serviceDetail(p))}${p.structured===false?' · 仅对话':''}</small></span><input type="radio" name="model" data-model value="${esc(p.id)}" ${provider===p.id?'checked':''} ${availableModel(p)?'':'disabled'}></label>`).join('')}
    ${desktop?`<details id="storageSettings"><summary>${icon('Database',16)}工作目录与导出${icon('ChevronDown',15)}</summary><div class="storage-body">正在读取…</div></details>`:''}
    <h3>操作记录</h3><p>消息、发送给模型的内容、答复和操作记录都保存在本机。记录含原文，请勿粘贴密码或密钥。</p>
    <button class="soft" data-act="showlog">${icon('History',16)}查看操作记录</button></div>`
  bindStorage()
  panel.showModal()
}
function setModel(value,refreshOptions=false){
  const reviewer=refreshOptions?$('#teamReviewer')?.value:null
  if(!refreshOptions||provider!==value)localStorage.setItem('mixwork-model',value)
  provider=value
  if(!canCollaborate())collaboration.clear()
  updateTeamButton(reviewer)
  for(const picker of document.querySelectorAll('.chat-input .picker')){
    if(refreshOptions)picker.outerHTML=modelSelect()
    else if(picker.querySelector('select')){
      picker.querySelector('select').value=provider
      picker.querySelector('.chosen').textContent=modelLabel()
    }
  }
  if(provider)panel.querySelector('.service-required')?.remove()
  if(tab==='info')renderInfo()
}
// The dialog owns the writable catalog. Only model summaries go into conversation pickers.
const deploymentNames={unspecified:'未指定',internal:'内部服务',local:'本机运行',external:'外部服务'}
function applyProviderModels(next){
  models=next.filter(p=>p.id!=='preview')
  const fallback=!!provider&&!models.some(p=>p.id===provider&&availableModel(p))
  setModel(fallback?'':provider,true)
  if($('[data-act=provider-manage]')&&panel.open)settings()
  if(fallback)tip('原服务不可用，请重新选择服务')
  return fallback
}
function providerButton(action,text,kind='soft',disabled=false){
  return `<button type="button" class="${kind}" data-provider-action="${action}" ${disabled?'disabled':''}>${text}</button>`
}
function providerCard(p){
  const h=p.health,current=provider===p.id
  const state=!p.enabled?'已停用':!p.available?'命令不可用':current?'当前选用':'已启用'
  return `<section class="provider-card" data-provider-id="${esc(p.id)}">
    <header><strong>${esc(p.label)}</strong><small>${state}</small></header>
    <small>${esc(deploymentNames[p.deployment])} · ${p.protocol==='text'?'纯文本':'JSON v1'} · ${p.structured?'支持协作':'仅对话'}</small>
    <code>${esc(p.command)}</code>
    <div class="provider-health ${h?h.ok?'ok':'failed':''}">${h?`${h.ok?'测试通过':'测试失败'} · ${fmt(h.at)} · ${esc(h.elapsedMs)} ms<br>${esc(h.message)}`:'尚未测试'}</div>
    ${p.busy?'<small>服务正在使用。暂停目标、等待运行结束或处理待裁决事项后，才能停用。</small>':p.bound?'<small>仍有关联任务或目标，暂时无法删除、修改命令或更换调用方式。</small>':''}
    <div class="provider-actions">
      ${providerButton('use',current?'已选用':'选用','soft',current||!availableModel(p))}
      ${providerButton('test','测试')}
      ${providerButton('edit','编辑')}${providerButton('toggle',p.enabled?'停用':'启用','soft',p.enabled&&p.busy)}
      ${providerButton('remove','删除','soft channel-danger',p.bound)}
    </div>
  </section>`
}
function providerEditor(p){
  const locked=p.bound?'disabled':''
  return `<form class="goal-editor" autocomplete="off">
    ${p.bound?'<p class="goal-info">仍有关联任务或目标，只能调整名称、超时和并发数。</p>':''}
    <label>服务名称<input id="providerLabel" maxlength="64" required value="${esc(p.label)}" placeholder="例如，研发助手"></label>
    <label for="providerCommand">CLI 可执行文件</label>
    <div class="row"><input id="providerCommand" required value="${esc(p.command)}" placeholder="输入绝对路径" spellcheck="false" ${locked}>${providerButton('pick',fileChoice,'soft',p.bound)}</div>
    <small>独立程序直接选可执行文件。Node.js 脚本请选择 node（Windows 选 node.exe），第一行参数填写脚本绝对路径。程序须支持非交互运行。</small>
    <label>启动参数 <small>可选 · 每行一个，最多 32 个，不加引号，禁止填写密钥</small>
      <textarea id="providerArgs" spellcheck="false" placeholder="--model&#10;my-model" ${locked}>${esc(p.args.join('\n'))}</textarea>
    </label>
    <div class="goal-fields">
      <label>输入输出协议<select id="providerProtocol" ${locked}>
        <option value="text">纯文本</option>
        <option value="mixwork.provider/v1" ${p.protocol==='mixwork.provider/v1'?'selected':''}>mixwork.provider/v1</option>
      </select></label>
      <label>服务部署位置<select id="providerDeployment" ${locked}>${Object.entries(deploymentNames).map(([key,label])=>`<option value="${key}" ${key===p.deployment?'selected':''}>${label}</option>`).join('')}</select></label>
    </div>
    <small id="providerProtocolHelp"></small>
    <label class="provider-capability"><input id="providerStructured" type="checkbox" ${p.structured?'checked':''} ${locked}>模型支持按提示返回结构化 JSON</label>
    <small>只返回文字时请取消勾选。长期目标、自主协作和交叉复核需要结构化 JSON。</small>
    <div class="goal-fields">
      <label>超时（秒）<input type="number" id="providerTimeout" min="1" max="900" required value="${esc(p.timeoutSeconds)}"></label>
      <label>最大并发数<select id="providerConcurrency"><option>1</option><option ${p.maxConcurrency===2?'selected':''}>2</option></select></label>
    </div>
    <p class="goal-info">仅添加信任的 CLI，先在终端完成登录。新增或修改命令、参数时，桌面端会请你确认。保存后可单独测试和选用。</p>
    <div class="provider-actions"><div role="alert"></div>${providerButton('back','取消')}<button class="primary" type="submit" data-provider-action="save">保存服务</button></div>
  </form>`
}
function providerSpec({label,command,args,protocol,structured,deployment,timeoutSeconds,maxConcurrency,enabled}){
  return {label,command,args,protocol,structured,deployment,timeoutSeconds,maxConcurrency,enabled}
}
async function manageProviders(){
  panel.innerHTML=`<div class="ptop"><h2>模型服务</h2>${btn('close','关闭','X')}</div>
    <div id="providerManager" class="settingsbody"><p role="status">正在读取模型服务…</p></div>`
  const body=$('#providerManager'),title=panel.querySelector('h2')
  let catalog,editing
  const visible=()=>body.isConnected&&panel.open
  function list(id){
    editing=null
    title.textContent='模型服务'
    body.innerHTML=`<div class="provider-toolbar">${providerButton('back','返回设置')}${providerButton('add',icon('Plus',15)+'添加 CLI','primary')}</div>
      <p>在这里管理手动添加的 CLI。测试会向已保存的服务发送固定探测内容，最多等待 30 秒，可能产生费用。</p>
      ${catalog.entries.map(providerCard).join('')||empty('尚未手动添加服务','可接入从标准输入读取请求、向标准输出写回答的 CLI。')}
      ${catalog.configFile?`<details class="provider-file"><summary>通过配置文件添加</summary>
        <p>配置文件中的服务由文件维护。保存后回到运行设置，点击「刷新服务」再选用。</p>
        <code>${esc(catalog.configFile)}</code></details>`:''}`
    body.scrollTop=0
    if(id)Array.from(body.querySelectorAll('[data-provider-id]')).find(row=>row.dataset.providerId===id)?.scrollIntoView({block:'nearest'})
  }
  function edit(entry){
    editing=entry||{id:null,label:'',command:'',args:[],protocol:'text',structured:true,deployment:'unspecified',timeoutSeconds:120,maxConcurrency:1,enabled:true}
    title.textContent=entry?'编辑模型服务':'添加 CLI'
    body.innerHTML=providerEditor(editing)
    const protocol=$('#providerProtocol')
    protocol.onchange=()=>{$('#providerProtocolHelp').textContent=protocol.value==='text'?'从标准输入读取提示词，标准输出只写最终答复。请关闭交互界面、进度条和欢迎语。':'标准输入为单行 JSON 请求。标准输出每行一个事件，以 result 结束。'}
    protocol.onchange()
    body.scrollTop=0
    $('#providerLabel').focus()
  }
  async function run(op,id,spec){
    if(body.inert)return
    body.inert=true
    const error=body.querySelector('[role=alert]')
    if(error)error.textContent=''
    try{
      const before=catalog
      catalog=await request(op,{revision:catalog.revision,id,...(spec?{spec}:{})})
      const fallback=applyProviderModels(catalog.models)
      if(!visible())return
      const added=!id&&catalog.entries.find(p=>!before.entries.some(prev=>prev.id===p.id))
      list(id||added?.id)
      if(!fallback&&op!=='provider_test')tip(added?'已添加服务，默认分析方式未更改':op==='provider_remove'?'已删除服务':'服务设置已更新')
    }catch(e){
      if(error&&visible())error.textContent=e.message
      else tip(e.message)
    }finally{body.inert=false}
  }
  body.oninput=e=>e.stopPropagation()
  body.onsubmit=e=>{
    e.preventDefault();e.stopPropagation()
    const field=id=>body.querySelector('#provider'+id).value
    const spec=providerSpec(editing)
    Object.assign(spec,{label:field('Label').trim(),timeoutSeconds:Number(field('Timeout')),maxConcurrency:Number(field('Concurrency'))})
    if(!editing.bound)Object.assign(spec,{
      command:field('Command').trim(),args:field('Args').split('\n').filter(s=>s.trim()),
      protocol:field('Protocol'),deployment:field('Deployment'),structured:$('#providerStructured').checked
    })
    run('provider_save',editing.id,spec)
  }
  body.onclick=async e=>{
    const b=e.target.closest('[data-provider-action]')
    if(!b||body.inert)return
    const row=b.closest('[data-provider-id]'),id=row?.dataset.providerId
    const p=catalog?.entries.find(entry=>entry.id===id)
    switch(b.dataset.providerAction){
      case 'back':return editing?list(editing.id):settings()
      case 'add':return edit()
      case 'edit':return edit(p)
      case 'pick':{
        const input=$('#providerCommand')
        b.disabled=true
        try{
          const path=await desktop.core.invoke('choose_cli')
          if(path&&input.isConnected){
            input.value=path
            const name=$('#providerLabel')
            const program=path.split(/[\\/]/).pop().replace(/\.exe$/i,'')
            if(!name.value.trim()&&program.toLowerCase()!=='node')name.value=program.slice(0,64)
            input.focus()
          }
        }catch(err){tip(String(err))}
        finally{b.disabled=false}
        break
      }
      case 'use':
        setModel(id)
        list(id);tip('已选用 '+p.label)
        break
      case 'test':
        b.textContent='测试中…'
        await run('provider_test',id)
        b.textContent='测试'
        break
      case 'toggle':return run('provider_save',id,{...providerSpec(p),enabled:!p.enabled})
      case 'remove':
        b.parentElement.innerHTML=`<span>删除此服务？历史记录仍会保留。</span>${providerButton('cancel','取消')}${providerButton('confirm-remove','确认删除','primary channel-danger')}`
        row.querySelector('[data-provider-action=cancel]').focus()
        break
      case 'cancel':return list(id)
      case 'confirm-remove':return run('provider_remove',id)
    }
  }
  try{
    catalog=await request('provider_catalog')
    if(visible()){applyProviderModels(catalog.models);list()}
  }catch(e){
    if(visible())body.innerHTML=`<p role="alert">${esc(e.message)}</p>${providerButton('back','返回设置')}`
  }
}
async function downloadRecords(all=false){
  if(desktop){
    const {file,local}=await request('export',{id:all?null:detail.item.id})
    tip('已保存到'+(local?(all?'Logs':'Archives'):'下载目录')+' · '+file)
    return
  }
  const a=document.createElement('a')
  if(all){a.href='/api/export';a.download='mixwork-log.json';a.click();return}
  a.href=URL.createObjectURL(new Blob([JSON.stringify(detail,null,2)],{type:'application/json'}))
  a.download='mixwork-'+detail.item.id+'.json';a.click();setTimeout(()=>URL.revokeObjectURL(a.href),5000)
}

function failureNotice(e){
  const raw=String(e.detail)
  const failed=raw.match(/^(.{1,80}) 调用失败。/)?.[1]
  const service=failed?`<b>${esc(failed)}</b> · `:''
  let hint=''
  if(/登录会话已过期|认证失败/.test(raw))hint='服务未能验证账号。请重新登录该服务，或请管理员检查账号设置。'
  else if(raw.includes('请检查可用额度'))hint='服务暂时无法处理请求。请检查账号额度，或稍后再试。'
  else if(raw.includes('无法连接模型服务'))hint='连接不上 AI 服务。请检查网络，稍后再试。'
  else if(raw.includes('未找到所选 CLI'))hint='本机找不到所选服务的程序。请检查是否已安装。'
  else if(raw.includes('CLI 响应超时'))hint='等待超时，未收到完整答复。再次发送前，请确认原请求是否已处理。'
  else if(raw.includes('请检查 CLI 的登录、版本与网络连接'))hint='AI 服务没有返回答复。请检查登录状态和网络连接。'
  const body=hint?`<div>${service}${hint}<details id="failure-${e.seq}"><summary>查看原始提示</summary>${esc(raw)}</details></div>`:`<span>${esc(raw)}</span>`
  return `<div class="notice failed">${icon('CircleAlert',16)}${body}</div>`
}
function message(e,goalRound,need,suggestion){
  const d=e.detail
  if(e.kind==='goal_link')return `<a class="goal-link" href="#item/${esc(d.id)}">${icon('Orbit',15)}${esc(e.title)} ${icon('ArrowUpRight',15)}</a>`
  if(e.kind==='goal_note'&&d.attachments)return `<div class="mine"><div class="bubble">${filesUI.sent(d,e.seq)}</div></div>`
  if(e.kind==='goal_signal'){
    const strategy={brief:'已要求精简输出，保留核对依据和验收要求。',refocus:'前两轮结果相同，本轮将从不同角度核对未确认的内容。'}[d.strategy]
    return `<details class="goal-signal" id="signal-${e.seq}"><summary>${icon('Radio',15)}第 ${d.used} 轮 · ${esc(e.title)} <small>${fmt(e.at)}</small>${icon('ChevronDown',14)}</summary><pre>${strategy?esc(strategy)+'\n\n':''}${esc(d.text)}</pre></details>`
  }
  if(e.kind==='goal_note')return `<div class="mine"><div class="bubble"><b>补充材料</b><div class="prose">${esc(d.text)}</div></div></div>`
  const adjustment=d?.adaptation
  const change=adjustment&&['retain','rollback','discard'].includes(adjustment.action)?esc(adjustment.message):''
  const reuse=d?.reusedDecision?`<a class="reuse-decision" href="#item/${esc(selected)}/event/${d.reusedDecision}">接入范围未变 · 查看原裁决 ${icon('ArrowUpRight',13)}</a>`:''
  const pendingNeed=suggestion||need
  if(e.kind==='goal_outcome'&&pendingNeed&&e.run===pendingNeed.run){
    const capability=!suggestion&&need.gap==='capability'
    return `<section class="goal-result next-evidence" data-run="${esc(e.run)}">
      <div><b>${capability?icon('Cable',15)+'能力缺口':icon('FileText',15)+'还需核对'}</b><span>${esc(pendingNeed.need)}</span></div>
      ${suggestion?`<p>${esc(suggestion.purpose)}</p>`:''}
      ${d.progress?`<p>${esc(d.progress.reason)}</p>`:''}
      ${change?`<p>${change}</p>`:''}
      ${reuse}${goalLookup(need?.lookup)}
      <footer>${need?`<button data-act="goal-source" data-head="${esc(need.head)}" data-lines="${esc(JSON.stringify(need.lines))}">查看依据 ${icon('ChevronRight',14)}</button>`:''}
        ${capability?'<button data-act="goal-sources">管理渠道</button>':''}
        <button data-act="goal-supply" data-run="${esc(e.run)}">${suggestion?'直接补充材料':'补充材料'} ${icon('ArrowUpRight',14)}</button>
        ${suggestion?`<button data-act="goal-connect" data-run="${esc(e.run)}">${esc(suggestion.action)}</button>`:''}</footer>
    </section>`
  }
  if(e.kind==='goal_outcome'){
    const past={active:'本轮分析完成',decision:'本轮提出了需要你决定的问题',failed:'本轮分析中断',paused:'本轮分析已取消'}
    const label=d.progress?.reason||past[d.state]||e.title
    const mark=d.progress?.action==='wait'?'CircleStop':d.state==='failed'?'CircleAlert':d.state==='decision'?'Scale':d.state==='paused'?'CircleStop':'CircleCheck'
    return `<div class="goal-result ${esc(d.state)}">${icon(mark,15)}<span>${esc(label)}${d.task?' · '+esc(d.task):''}${change?'<br>'+change:''}${reuse?'<br>'+reuse:''}</span></div>`
  }
  if(e.kind==='skill_stop')return `<div class="goal-result">${icon('CircleStop',16)}<span>已停用自建技能「${esc(d.name)}」</span></div>`
  if(e.kind==='team_round')return teamSummary(e,goalRound)
  if(e.kind==='source')return `<details class="source" ${detail.runs.length?'':'open'}><summary>${icon('FileText',17)}${esc(d.file)} · ${esc(d.version)}${icon('ChevronDown',15)}</summary><article class="doc">${documentView(d.text)}</article></details>`
  if(e.kind==='input')return `<div class="mine"><div class="bubble">${filesUI.sent(d,e.seq)}</div><time>${time(e.at)}</time></div>`
  if(e.kind==='decision')return `<div class="mine"><div class="bubble">${e.kind==='decision'?'<b>我的决定</b>':''}<div class="prose">${esc(d.answer||d.text)}</div></div><time>${time(e.at)}</time></div>`
  if(e.kind==='late_receipt')return `<article class="reply"><header>原请求的迟到答复 <time>${time(e.at)}</time></header><div class="prose">${esc(d.body)}</div></article>`
  if(e.kind==='result')return `<article class="reply"><header><img src="/mark.svg" width="20" alt="">${esc(selectedName(e.actor))}<time>${time(e.at)}</time><button type="button" data-act="copy-reply" class="copy-reply" aria-label="复制答复" title="复制答复">${icon('Copy',15)}</button>${goalRound&&!detail.item.archived?`<button class="ask-answer" data-act="goal-ask" data-seq="${e.seq}" title="带上此答复和草稿到新对话，不消耗目标轮次">在新对话追问</button>`:''}</header><div class="prose">${esc(d.body)}</div>${d.question?`<strong>${esc(d.question)}</strong>`:''}</article>`
  if(e.kind==='failed')return failureNotice(e)
  if(e.kind==='cancelled')return `<div class="notice ${e.kind}">${icon('CircleAlert',16)}<span>${esc(d)}</span></div>`
  return ''
}
function reconciliationCard(check,run){
  if(!check)return ''
  const {sources,rows:{key,field,same,different,left,right}}=check
  const original=(side,line)=>{
    if(!line)return '<span class="pair-absent">未找到同编号</span>'
    const source=sources[side]
    return `<button type="button" data-act="goal-source" data-head="${esc(source.head)}" data-lines="[${esc(line)}]" aria-label="查看${esc(source.label)}第${esc(line)}行">第 ${esc(line)} 行 ${icon('ArrowUpRight',12)}</button>`
  }
  const row=(label,a,b)=>`<div class="pair-row"><span>${label}</span>${original(0,a)}${original(1,b)}</div>`
  const missing=left.length+right.length
  return `<details class="pair-check" id="pair-${esc(run)}" data-run="${esc(run)}">
    <summary>${icon('Layers',16)}<span><b>按${esc(key)}核对${esc(field)}</b>
      <small>${different.length} 项不同 · ${missing} 项仅一侧有 · ${same.length} 项相同</small></span>${icon('ChevronDown',15)}</summary>
    <div class="pair-table">
      <div class="pair-row pair-label"><span>核对结果</span>${sources.map(x=>`<span>${esc(x.label)}</span>`).join('')}</div>
      ${different.map(([a,b])=>row('不同',a,b)).join('')}
      ${left.map(a=>row('仅左侧',a,null)).join('')}${right.map(b=>row('仅右侧',null,b)).join('')}
      ${same.map(([a,b])=>row('相同',a,b)).join('')}
    </div><p>点行号查看本轮原文。差异只反映两份清单的记录，仍需查证。</p>
  </details>`
}
function transcript(events){
  let lastDay=''
  const checks=new Map(events.filter(e=>e.kind==='team_round'&&e.detail.reconciliation).map(e=>[e.run,e.detail.reconciliation]))
  const goalRounds=new Map(),last=currentGoalRound(),need=activeNeed(last),suggestion=activeRequest(last)
  return events.map(e=>{
    if(e.kind==='goal_signal')goalRounds.set(e.run,e.detail.used)
    const html=message(e,goalRounds.get(e.run),need,suggestion)
    if(!html)return ''
    const separator=lastDay!==day(e.at)?`<div class="date">${shortDate(e.at)}</div>`:''
    lastDay=day(e.at)
    return separator+html+(e.kind==='result'?reconciliationCard(checks.get(e.run),e.run):'')
  }).join('')
}
function decision(i){
  const scope=i.id+'-decision'
  return `<form class="choices" data-form="decision" data-scope="${scope}"><h3>${icon('Scale',17)}请你做个决定</h3>
    ${i.options.map((o,k)=>`<button type="button" data-opt="${k}" aria-pressed="${drafts.get(scope)===o}">${esc(o)}</button>`).join('')}
    <textarea name="input" maxlength="4000" required placeholder="选择上方方案或填写你的意见">${esc(drafts.get(scope))}</textarea>
    <div class="row"><small>${detail.goal?'确认后会使用剩余授权重新分析。':'仅记录本次决定，不执行外部动作。'}</small><button type="submit" class="primary">确认决定</button></div>
  </form>`
}
function memoryHint(item,m){
  if(!m||busy(item)||item.archived)return ''
  const review=m.pending||m.soon
  const discover=!review&&m.candidates
  if(!review&&!discover)return ''
  const text=m.pending?m.pending+' 条记忆已暂停，查看依据':m.soon?m.soon+' 条记忆临近复核':
    '发现 '+m.candidates+' 个可跟踪字段'
  return `<a class="memory-hint ${review?'needs-review':''}" href="#memory/${esc(item.id)}${discover?'/sources':''}">
    ${icon(review?'CircleAlert':'BookOpen',15)}${text}${icon('ChevronRight',14)}</a>`
}
function scheduleMemory(next,refresh){
  clearTimeout(memoryTimer)
  if(Number.isFinite(next))memoryTimer=setTimeout(refresh,Math.min(2147483647,Math.max(1000,next-Date.now()+50)))
}
function thread(){
  const {item:i,events,runs}=detail
  const first=!$('#conversation')
  const g=detail.goal,demo=i.channel==='skill_demo'
  const files=desktop?`<a class="iconbtn item-files" href="#artifacts/${esc(i.id)}" title="查看本事项成果" aria-label="查看本事项成果">${icon('Layers3',19)}</a>`:''
  const memoryTitle='本事项记忆与依据'+(detail.memory?.active?' · '+detail.memory.active+' 条有效':'')
  const memory=desktop&&!demo?`<a class="iconbtn item-memory" href="#memory/${esc(i.id)}" title="${memoryTitle}" aria-label="本事项记忆与依据">${icon('BookOpen',19)}</a>`:''
  const follow=desktop&&!demo&&!g&&!i.archived&&i.state==='done'?`<button class="soft follow-action" data-act="goal-track" title="跟进这件事" aria-label="跟进这件事">${icon('Orbit',15)}<span>持续跟进</span></button>`:''
  const buttons=`${g?'':pill(i)}${follow}${files}${memory}${btn('export','导出本事项完整记录','Download')}${!busy(i)&&!liveGoal(g)?btn(i.archived?'restore':'archive',i.archived?'恢复事项':'归档事项',i.archived?'ArchiveRestore':'Archive'):''}`
  document.title=i.title+' · MixWork'
  if(first)page.innerHTML=top(i.title,buttons)+(g?'<div id="goalTop"></div>':'')+'<div id="conversation" class="scroll"><section class="messages"></section></div><div class="dock"></div>'
  else $('.workspace-top').outerHTML=top(i.title,buttons)
  if(g)$('#goalTop').innerHTML=goalPanel(g,i.archived)
  const scroller=$('#conversation'),list=$('.messages')
  if(first){
    scroller.insertAdjacentHTML('afterend','<div class="jump-latest"><button class="soft" data-act="latest" hidden>回到最新 '+icon('ChevronDown',14)+'</button></div>')
    const jump=$('.jump-latest button')
    scroller.onscroll=()=>{jump.hidden=scroller.scrollHeight-scroller.scrollTop-scroller.clientHeight<150}
  }
  const stick=first||scroller.scrollHeight-scroller.scrollTop-scroller.clientHeight<95
  const opened=list.querySelector('.source')?.open
  const openChoice=list.querySelector('.choices')
  const openedTeams=[...list.querySelectorAll('.team-card[open],.pair-check[open],.goal-signal[open],.notice.failed details[open]')].map(el=>el.id)
  const last=events.at(-1)?.run
  const step=busy(i)&&last&&events.findLast(e=>e.run===last&&['team_step','team_plan','team_owner','team_start'].includes(e.kind))
  const working=busy(i)?`<div class="working">${icon('LoaderCircle',17)}${esc(selectedName(step?.kind==="team_step"?step.actor:runs.at(-1)?.provider))} · ${step?esc(step.title):status[i.state]}<button class="soft" data-act="cancel">取消分析</button></div>`:''
  const retry=!g&&!demo&&!i.archived&&['failed','cancelled'].includes(i.state)?`<div class="retry-actions">
    <button data-act="retry" class="soft retry">取回上次输入</button>
    ${i.state==='failed'?'<button data-act="settings" class="soft">更换服务</button>':''}
    <small>取回后可编辑，确认发送才会再次提交。</small></div>`:''
  const needsDecision=i.state==='decision'&&!i.archived&&g?.provider!=='preview'
  const justAnswered=!busy(i)&&list.querySelector('.working')&&events.findLast(e=>e.kind==='result')?.run===last
  // CLI progress can arrive several times a second. Keep the transcript DOM
  // and selection intact until something visible actually changes.
  // Goal hints can change when a memory expires or a channel is paused,
  // even if no new chat message was added.
  const signature=JSON.stringify([events.findLast(e=>e.kind!=='cli')?.seq,i.state,i.archived,working,detail.memory])
  if((!openChoice||!needsDecision)&&(g||list.dataset.signature!==signature)){
    list.innerHTML=transcript(events)+working+retry+memoryHint(i,detail.memory)+(needsDecision?decision(i):'')
    list.dataset.signature=signature
  }
  for(const key of openedTeams){const el=document.getElementById(key);if(el)el.open=true}
  if(opened!=null&&list.querySelector('.source'))list.querySelector('.source').open=opened
  const dock=$('.dock')
  if(i.archived)dock.innerHTML='<div class="archived">对话已归档<button class="soft" data-act="restore">恢复事项</button></div>'
  else if(demo)dock.innerHTML='<div class="archived">旧版试跑记录，仅供查看</div>'
  else if(needsDecision)dock.innerHTML=''
  else if(g){
    if(g.state==='active'&&g.provider!=='preview'){
      if(!dock.querySelector('form'))dock.innerHTML=`<form class="composer" data-form="goalNote" data-scope="${i.id}"><textarea rows="1" name="input" maxlength="2000" placeholder="补充最新情况，重新分析…" aria-label="补充目标材料" aria-describedby="goalNoteHint">${esc(drafts.get(i.id))}</textarea><button type="submit" class="primary send" aria-label="提交材料">${icon('ArrowUp',20)}</button></form><div id="goalNoteHint"></div>`
      const hint=$('#goalNoteHint')
      if(hint){
        const initial=g.note&&events.findLast(e=>e.kind==='goal_note')?.detail.attachments
        const replace=initial?'本次补充会替换最初勾选的附件文字。':g.note?'新内容会替换上次补充的材料。':''
        hint.textContent=(replace?replace+'原内容仍可在记录中查看。':'')+'发送后重新分析，剩余 '+(g.budget-g.used)+' 轮。'
      }
    }else dock.innerHTML=''
  }else if(!dock.querySelector('form'))dock.innerHTML=composer(i.id)
  const warn=!g&&!demo&&!i.archived&&!needsDecision&&detail.memory?.freshContext
  dock.querySelector('.context-notice')?.remove()
  if(warn){
    const n=recentFiles().length
    dock.insertAdjacentHTML('afterbegin',`<div class="context-notice" role="status"><span>记忆已更新 · 下次发送不含旧对话${n?'和附件':''}</span>${n?`<button data-act="reuse-last" type="button">带上上次 ${n} 份附件</button>`:''}</div>`)
  }
  const input=dock.querySelector('textarea')
  if(input){
    if(!g)input.placeholder=busy(i)?'分析中，可先写下下一条消息…':'继续讨论…'
    resizeInput(input)
  }
  if(stick&&(runs.length||!first)){
    scroller.scrollTop=scroller.scrollHeight
    const answer=justAnswered&&i.state==='done'&&list.querySelector('.reply:last-of-type')
    if(answer&&answer.offsetHeight>scroller.clientHeight-42)answer.scrollIntoView({block:'start'})
  }
  scroller.onscroll()
  if(!compact.matches&&first&&!i.archived&&!needsDecision&&!document.body.classList.contains('activity-open'))input?.focus({preventScroll:true})
}
async function loadThread(id,version,seq){
  const data=await request('items/'+id)
  if(version!==navVersion||selected!==id)return
  if(detail?.events.at(-1)?.seq>data.events.at(-1)?.seq)return
  scheduleMemory(data.memory?.next,()=>loadThread(id,version).catch(()=>tip('记忆状态刷新失败')))
  if(detail&&detail.events.at(-1)?.seq===data.events.at(-1)?.seq&&!seq&&
      JSON.stringify(detail.memory)===JSON.stringify(data.memory)&&JSON.stringify(detail.skillOrigins)===JSON.stringify(data.skillOrigins))return
  const plan=panel.open&&$('#goalPlan')
  if(plan&&data.goal){
    const open=new Map([...plan.querySelectorAll('details')].map(d=>[d.dataset.planSeq,d.open]))
    const scroll=plan.scrollTop
    plan.innerHTML=goalPlanBody(data)
    for(const d of plan.querySelectorAll('details'))if(open.has(d.dataset.planSeq))d.open=open.get(d.dataset.planSeq)
    plan.scrollTop=scroll
  }
  const discovery=panel.open&&$('#goalDiscovery')
  if(discovery&&JSON.stringify(data.goal?.discovery)!==JSON.stringify(detail?.goal?.discovery)){
    discovery.innerHTML=discoveryBody(data.goal?.discovery)
    discovery.scrollTop=0
  }
  detail=data
  thread();layout()
  if(seq)openInfo('trace',seq)
  else renderInfo()
}

const eventIcons={channel_change:'Cable',channel_sample:'FileText',channel_error:'CircleAlert',channel_duplicate:'History',memory_check:'BookOpen',memory_sample:'FileText',memory_change:'BookOpen',memory_use:'BookOpen',demo_start:'Sprout',skill_check:'ListTodo',skill_stop:'CircleStop',team_start:'Network',team_plan:'Workflow',team_reserve:'Network',team_route:'Scale',team_step:'CircleDot',team_reply:'MessagesSquare',team_owner:'Scale',team_tool:'Cable',team_round:'CircleCheck',team_receipt:'FileOutput',input:'MessageCircle',result:'CircleCheck',source:'FileText',decision:'Scale',failed:'CircleAlert',output:'FileOutput',cli:'SquareTerminal',queued:'Clock',prompt:'FileInput',start:'Sparkles',archive:'Archive',restore:'ArchiveRestore',cancelled:'CircleStop'}
function eventList(events,global){
  let last=''
  return events.map(e=>{
    const today=day(e.at)
    const heading=today===last?'':`<h3 class="day">${shortDate(e.at)}</h3>`
    last=today
    const line=`<span class="event-icon ${e.kind}">${icon(e.kind==='artifact'?'Layers3':eventIcons[e.kind]||'Activity',16)}</span><span class="event-text"><b>${esc(e.title)}</b>
      ${global?`<span>${esc(e.itemTitle)}</span>`:''}<small>${time(e.at)} · ${esc(selectedName(e.actor))}</small></span>`
    if(global)return heading+`<a class="event" href="${recordHref(e)}">${line}</a>`
    return heading+`<details class="event-detail" id="event-${e.seq}"><summary class="event">${line}${icon('ChevronDown',14)}</summary>
    ${metricOrigin?.hash===location.hash&&metricOrigin.seq===e.seq?`<a class="measure-return" href="#watch">${icon('ChevronLeft',14)} 返回目标表现</a>`:''}
    <pre data-seq="${e.seq}"></pre>
    <code>#${e.seq} · ${fmt(e.at,true)}\n动作摘要 ${e.hash}${e.run?'\n运行编号 '+e.run:''}</code></details>`
  }).join('')||empty('暂无动态')
}
function infoContent(){
  if(tab==='trace'){
    const entries=detail?[...detail.events].reverse():activity.slice(0,12)
    return eventList(entries,!detail)+'<a class="all" href="#log">全部操作记录 '+icon('ChevronRight',14)+'</a>'
  }
  if(tab==='decision'){
    const pendingItems=items.filter(i=>!i.archived&&i.state==='decision')
    return pendingItems.map(i=>`<a href="#item/${i.id}" data-choose class="event"><span class="event-icon decision">${icon('Scale',17)}</span><span class="event-text"><b>${esc(i.title)}</b><span>${esc(i.question)}</span></span></a>`).join('')||empty('暂时没有需要你决定的事','需要你做取舍时，会在这里列出。')
  }
  const i=detail?.item
  const fields=i?[['状态',i.archived?'已归档':status[i.state]],['来源',i.channel==='skill_demo'?'本地试跑':i.channel==='project'?'设计草案':'工作台'],['创建时间',fmt(i.created,true)],['最近更新',fmt(i.updated,true)],['分析次数',detail.runs.length],['最近模型',selectedName(detail.runs.at(-1)?.provider)||'暂未调用'],['记录数',detail.events.length],['事项编号',i.id]]:
    [['当前入口',entryName],['默认分析方式',selectedName(provider)],['事项总数',items.length],['分析中',items.filter(busy).length],['已归档',items.filter(i=>i.archived).length]]
  return `${skillShelf()}<dl>${fields.map(([k,v])=>`<div><dt>${k}</dt><dd>${esc(v)}</dd></div>`).join('')}</dl>
    ${i?'<button data-act="export" class="soft">导出本事项记录</button>':'<button data-act="settings" class="soft">运行设置</button>'}`
}
function renderInfo(seq){
  if(reading){
    const add=aside.querySelector('.reader-add')
    if(add&&activeNeed()?.run!==reading.run)add.remove()
    return
  }
  if(!['home','item'].includes(view)){aside.innerHTML='';return}
  const opened=[...aside.querySelectorAll('details[open]')].map(el=>el.id)
  const scroll=aside.querySelector('.feed')?.scrollTop||0
  const count=items.filter(i=>i.state==='decision'&&!i.archived).length
  aside.innerHTML=`<div class="identity">
    ${controls('收起信息栏','data-tab="content"','X')}
    <div class="avatar"><img src="/mark.svg" width="44" alt=""></div>
    <strong>MixWork</strong><span class="live"></span>
    </div>
    <div class="tabs">${[['trace','动态','Activity'],['decision','待决定','Scale'],['info','详情','Info']].map(([id,label,ic])=>`<button data-info="${id}" aria-pressed="${tab===id}">${icon(ic,15)}${label}${id==='decision'&&count?' '+count:''}</button>`).join('')}</div>
    <div class="feed">${infoContent()}</div>`
  connection()
  for(const id of opened){const entry=document.getElementById(id);if(entry)entry.open=true}
  $('.feed').scrollTop=scroll
  const focus=seq&&document.getElementById('event-'+seq)
  if(focus){focus.open=true;focus.scrollIntoView({block:'start'})}
}

// Expanding a journal row is the only time the desktop needs the raw prompt
// or provider output. The browser API already returns these with the thread.
aside.addEventListener('toggle',async e=>{
  const row=e.target
  if(!row.open||!row.matches('.event-detail')||!detail)return
  const pre=row.querySelector('pre')
  const seq=Number(pre.dataset.seq)
  const event=detail.events.find(x=>x.seq===seq)
  if(!event||pre.dataset.loaded)return
  try{
    const data=event.detail===undefined?await request('event',{id:detail.item.id,seq}):event.detail
    if(!pre.isConnected)return
    pre.textContent=typeof data==='string'?data:JSON.stringify(data,null,2)
    pre.dataset.loaded='1'
  }catch(err){pre.textContent=err.message}
},true)


// Only the desktop process owns the long-running goal and its permissions.
let logQuery=null
let monitor,watchRequest=0,watchLimit=30,highlight=null,watchSnapshot=null
const watchId='system-reliability'
const recordHref=e=>desktop&&e.item===watchId?'#watch/event/'+e.seq:'#item/'+e.item+'/event/'+e.seq
function updateMonitor(goal){
  monitor=goal
  const target=$('.monitor-link')
  if(!target||!monitor)return
  target.classList.toggle('current',view==='watch')
  const count=monitor.pending
  target.innerHTML=icon('Activity',17)+'运行检查'+`<span class="mon-state ${count?'attention':monitor.enabled?'on':''}">${count?count+' 待处理':monitor.enabled?'值守中':monitor.version?'已暂停':'手动检查'}</span>`
}
const reasonLabels={
  partial:['协作未完成','已有步骤返回结果，但本轮未通过全部检查。请核对原对话中的中断原因，重新提交可能再次计费。'],
  login:['需要登录','请在终端恢复此服务的登录。相关任务没有自动重发。'],
  missing:['命令不可用','确认命令未启动，等待本机恢复可执行文件。'],
  review:['建议检查后重试','该次命令未启动，当前已找到命令。请核对环境后在原对话决定是否重试。'],
  incomplete:['缺少可读答复','已有完成记录，但未找到与原请求匹配的可读答复。'],
  unknown:['送达情况未知','本机没有足够的交付证据。先查服务端回执，避免重复提交或计费。']
}
function watchIssues(cases,total){
  if(!cases.length)return `<div class="no-issues">${icon('CircleCheck',17)}${monitor.checked?'暂无待处理事项':'检查后会在这里列出中断的请求和建议。'}</div>`
  const groups=new Map()
  for(const c of cases){
    const key=c.state+'-'+c.provider
    if(!groups.has(key))groups.set(key,[])
    groups.get(key).push(c)
  }
  const html=Array.from(groups.values(),group=>{
    const c=group[0]
    const [name,desc]=reasonLabels[c.state]||reasonLabels.unknown
    return `<section class="issue"><header><strong>${esc(selectedName(c.provider))} · ${name}</strong><small>${group.length} 项</small></header>
    <p>${desc}</p>${group.map(x=>`<div class="issue-line"><div><a href="#item/${x.item}/event/${x.evidence}">${esc(x.title)} ${icon('ChevronRight',14)}</a>
      <small>#${x.evidence} · ${fmt(x.ended||x.inspected)}${monitor.enabled&&x.follow_up&&(!monitor.expires||x.follow_up<monitor.expires)?' · 复查 '+fmt(x.follow_up):''}</small></div>
      <button data-act="resolve" data-run="${x.run}" class="soft">记录处理</button></div>`).join('')}</section>`
  }).join('')
  return html+(cases.length<total&&cases.length<1000?'<button class="soft" data-act="watchmore">查看更多</button>':'')
}
function formatAudit(data){
  const link=/^[\w-]+$/.test(data.item)&&Number.isSafeInteger(data.evidence)?
    `<a class="audit-origin" href="#item/${data.item}/event/${data.evidence}">查看原始记录 #${data.evidence} ${icon('ChevronRight',14)}</a>`:''
  return link+'<pre>'+esc(JSON.stringify(data,null,2))+'</pre>'
}
let metricDays=30,metricOpen='',metricReport=null,metricOrigin=null
const goalMeasures=[
  {key:'autonomy',name:'自主达成率',values:(c,a)=>[a?.independent||0,c.goals],unit:'个目标',
    note:()=> '统计本期有分析记录的目标。只有复核确认完成，且从创建到完成未发生人工裁决、补充、重试、暂停或调整配置等操作，才计作自主达成。初始附件和渠道投递不计入人工操作。'},
  {key:'goals',name:'目标达成率',values:c=>[c.completed,c.goals],unit:'个目标',
    note:c=>`${c.goals} 个有分析记录的目标中，${c.completed} 个经复核确认完成。手动结束不算达成，仍在跟进的目标也不代表失败。`},
  {key:'progress',name:'有效推进率',values:c=>[c.advanced,c.rounds],unit:'轮',
    note:c=>`只计完成目标，或安排的下一步在本期用相同材料通过核对的轮次。另有 ${c.pending} 轮待验证、${c.waiting} 轮等材料、${c.decisions} 轮需裁决、${c.repeated} 轮重复、${c.interrupted} 轮中断。`},
  {key:'people',name:'人工介入率',values:c=>[c.assisted,c.goals],unit:'个目标',
    note:()=> '统计本期有人补充材料、提交裁决或确认重试的目标，每个目标只算一次。初始附件和渠道投递不计入。必要的人工裁决也计入此项。'},
  {key:'repairs',name:'自动纠错成功率',values:c=>[c.repaired,c.repairs],unit:'次修正',
    note:c=>c.repairs?'启动自动修正后，只有通过独立复核并保存正式结果才算成功。手动重试另计。':'本期没有启动自动修正，无法计算成功率。'},
  {key:'calls',name:'需关注的调用',values:c=>[c.interruptedCalls+c.repeatedCalls,c.calls],unit:'次尝试',
    note:c=>`中断轮次占 ${c.interruptedCalls} 次，重复核对占 ${c.repeatedCalls} 次。部分命令可能未启动，重复核对也可能有用。实际费用请查看服务账单。`}
]
function measureValue(measure,counts,autonomy){
  const [part,total]=measure.values(counts,autonomy)
  const count=`${part} / ${total} ${measure.unit}`
  if(!total)return ['—','暂无样本']
  if(measure.key==='calls')return [part+' 次','共 '+total+' 次尝试']
  return [(100*part/total).toLocaleString('zh-CN',{maximumFractionDigits:1})+'%',count]
}
function autonomyDetails(report){
  if(!report.autonomy)return ''
  const {current,previous}=report
  const {current:now,previous:before}=report.autonomy
  const ratio=(n,d)=>d?`${(100*n/d).toLocaleString('zh-CN',{maximumFractionDigits:1})}%`:'—'
  const rows=[
    ['请求裁决',c=>`${c.decisions} 次`],
    ['需裁决轮次占比',c=>ratio(c.decisions,c.rounds)],
    ['有效推进率',c=>ratio(c.advanced,c.rounds)],
    ['分析中断率',c=>ratio(c.interrupted,c.rounds)],
    ['沿用接入裁决',(_,a)=>`${a.reused} 次`]
  ]
  return `<table class="autonomy-compare" aria-label="自主性与交付表现"><thead><tr><th>分析表现</th><th>近 ${report.days} 天</th><th>此前 ${report.days} 天</th></tr></thead>
    <tbody>${rows.map(([name,value])=>`<tr><th>${name}</th><td>${current.rounds?value(current,now):'—'}</td><td>${previous.rounds?value(previous,before):'—'}</td></tr>`).join('')}</tbody></table>
    <p>本期共 ${current.rounds} 轮，上期 ${previous.rounds} 轮。任务难度和数量可能变化，复核通过也不能证明外部业务已经完成。</p>`
}
function metricDetails(measure,report){
  const {previous,examples,days,current}=report
  const [rate,detail]=measureValue(measure,previous,report.autonomy?.previous)
  const actions=measure.key==='people'&&report.autonomy?.current
  const rows=examples[measure.key]||[]
  const a=measure.key==='repairs'&&report.adjustments
  const team=measure.key==='progress'&&report.teamAdjustments
  return `<div class="measure-detail" id="measureDetail">
    <strong>此前 ${days} 天　${rate==='—'?detail:rate+'（'+detail+'）'}</strong>
    <p>${esc(measure.note(current))}</p>
    ${measure.key==='autonomy'?autonomyDetails(report):''}
    ${actions?`<p>本期提交裁决 ${actions.answers} 次，补充材料 ${actions.notes} 次，确认重试 ${actions.retries} 次。一个目标可以发生多次操作。</p>`:''}
    ${team&&(team.trials||team.rolled_back)?`<p>本期试用协作调整 ${team.trials} 轮，保留 ${team.retained} 次，停止试用 ${team.discarded} 次，撤回 ${team.rolled_back} 次。调整通过不等于目标已经推进。</p>`:''}
    ${a&&(a.trials||a.rolled_back)?`<p>为减少格式错误，本期试用精简复核提示 ${a.trials} 轮，保留 ${a.retained} 次，停止试用 ${a.discarded} 次，恢复原提示 ${a.rolled_back} 次。与纠错成功率分开统计。</p>`:''}
    ${rows.length?`<div class="measure-examples"><small>本期最近 ${rows.length} 条记录</small>${rows.map(row=>`<a href="#item/${esc(row.item)}/event/${row.seq}">
      <span>${esc(row.title)}</span><small>${esc(row.label)} · ${fmt(row.at)} ${icon('ChevronRight',13)}</small>
    </a>`).join('')}</div>`:''}
  </div>`
}
function goalMetrics(report){
  const c=report?.current
  const selected=goalMeasures.find(m=>m.key===metricOpen)
  const range=[7,30,90].map(n=>`<option value="${n}" ${metricDays===n?'selected':''}>近 ${n} 天</option>`).join('')
  const heading=`<header><h3>长期目标表现</h3><select aria-label="统计时间" id="metricDays">${range}</select></header>`
  if(!c)return heading+'<p class="muted">暂时无法读取目标记录。<button data-act="watchmetrics" class="soft">重新读取</button></p>'
  if(!c.rounds&&!report.previous.rounds)return heading+'<p class="muted">这段时间还没有已结束的分析轮次。长期目标运行后会自动统计，无需开启值守。</p>'
  return heading+`<p class="muted">${c.goals} 个目标 · ${c.rounds} 轮分析 · ${c.calls} 次调用尝试<span>不含已取消和执行中的轮次</span></p>
    <div class="measure-list">${goalMeasures.filter(m=>m.key!=='autonomy'||report.autonomy).map(m=>{
      const [value,count]=measureValue(m,c,report.autonomy?.current)
      return `<button type="button" data-act="watchmetric" data-key="${m.key}" aria-expanded="${selected===m}">
        <span>${m.name}</span><b>${value}</b><small>${count}</small>
      </button>`
    }).join('')}</div>
    ${selected?metricDetails(selected,report):'<div class="measure-hint">点选指标，查看计算方法、上期对比和近期记录。</div>'}`
}
async function watchPage(seq){
  const version=++watchRequest
  let data,extra,report
  try{
    [data,report]=await Promise.all([request('watch',{limit:watchLimit}),request('goal_metrics',{days:metricDays}).catch(()=>null)])
    if(seq&&!data.audit.some(e=>e.seq===seq))extra=await request('event',{id:watchId,seq})
  }catch(e){if(version===watchRequest&&view==='watch')tip(e.message);return}
  if(view!=='watch'||version!==watchRequest)return
  // A completed check and its delayed desktop notification can arrive while
  // a user is selecting a period. Keep the controls mounted for identical data.
  const snapshot=JSON.stringify([data,seq,extra,metricDays,report?.current,report?.previous,report?.adjustments,report?.teamAdjustments,report?.autonomy,report?.examples])
  if(snapshot===watchSnapshot)return
  watchSnapshot=snapshot
  metricReport=report
  const {goal:g,counts,cases,audit}=data
  const open=[...page.querySelectorAll('.audit[open]')].map(el=>el.id)
  const old=$('.watch-scroll')?.scrollTop||0
  const period=$('#watchPeriod')?.value||g.period
  const hours=$('#watchHours')?.value??'24'
  updateMonitor(g)
  const options=(choices,selected)=>choices.map(([val,name])=>`<option value="${val}" ${String(val)===String(selected)?'selected':''}>${name}</option>`).join('')
  const controls=g.enabled?
    `<span>每 ${g.period} 分钟复查 · ${g.expires?fmt(g.expires)+' 截止':'持续至手动暂停'}</span><button class="soft" data-act="watchstop">暂停值守</button>`:
    `<label>复查间隔 <select id="watchPeriod">${options([[1,'1 分钟'],[15,'15 分钟'],[60,'1 小时'],[360,'6 小时']],period)}</select></label>
      <label>持续时间 <select id="watchHours">${options([[1,'1 小时'],[24,'24 小时'],[168,'7 天'],['','直到暂停']],hours)}</select></label>
      <button class="primary" data-act="watchstart">${icon('Radio',16)}开启值守</button>`
  const recovered=counts.total-counts.verified-counts.handled-counts.pending
  const auditRow=e=>`<details class="audit" id="audit-${e.seq}"><summary><span>${icon('Activity',15)}${esc(e.title)}</span><small>${fmt(e.at,true)}　#${e.seq}</small></summary>${formatAudit(e.detail)}</details>`
  document.title='运行检查 · MixWork'
  page.innerHTML=top('运行检查','<button class="soft" data-act="watchnow">'+icon('RotateCcw',15)+'检查一次</button>')+`
    <div class="scroll watch-scroll"><div class="watch-body">
      <section class="watch-hero">
        <div class="goal-name"><span>${icon('Activity',22)}</span><h2>分析可靠性</h2><small class="mon-state ${g.enabled?'on':''}">${g.enabled?'值守中':g.version?'已暂停':'未开启'}</small></div>
        <p>检查本机对话，找出中断或缺失的答复。值守期间若服务意外退出，重启后可从已保存的完整回执恢复答复。检查本身不调用模型，也不会重发请求。</p>
        <div class="watch-controls">${controls}</div>
        <div class="watch-note">${g.enabled?'关窗后会继续检查和已提交的分析。休眠后唤醒会补查，关机后需重新打开工作台。':'开启后，关窗仍会继续值守和已提交的分析。暂停后关闭所有窗口，后台服务随之退出。'}</div>
      </section>
      <div class="watch-times"><span>上次检查　${g.checked?fmt(g.checked,true):'尚未检查'}</span><span>下次检查　${g.enabled?(g.expires&&g.due>=g.expires?'新结果到达时，到期即暂停':'收到新结果或 '+fmt(g.due,true)):'未安排'}</span></div>
      <div class="watch-stats">${[['已核对',counts.total],['有可读答复',counts.verified],['待处理',counts.pending],['人工处理',counts.handled]].map(([k,n],j)=>`<div><small>${k}</small><b class="${j===2&&n?'warn':''}">${n}</b></div>`).join('')}</div>
      <p class="muted">${recovered>0?'另有 '+recovered+' 项已重试通过。':''}按已结束的请求统计，取消的请求不计入。可读性检查不判断答复内容是否正确。</p>
      <h3>待处理</h3>${watchIssues(cases,counts.pending)}
      <section class="goal-metrics" aria-label="长期目标表现">${goalMetrics(report)}</section>
      <h3>值守记录 <a href="#log">全部操作记录 ${icon('ChevronRight',14)}</a></h3>
      ${extra?`<details class="audit" id="audit-${seq}"><summary>历史记录 #${seq}</summary>${formatAudit(extra)}</details>`:''}
      ${audit.map(auditRow).join('')||'<p class="muted">还没有检查记录</p>'}
    </div></div>`
  $('.goal-metrics').onchange=async e=>{
    if(e.target.id!=='metricDays')return
    metricDays=Number(e.target.value)
    await watchPage(highlight)
    $('#metricDays')?.focus({preventScroll:true})
  }
  for(const id of open){const el=document.getElementById(id);if(el)el.open=true}
  $('.watch-scroll').scrollTop=old
  if(seq&&seq!==highlight){
    highlight=seq
    const el=document.getElementById('audit-'+seq)
    if(el){el.open=true;el.scrollIntoView({block:'center'})}
  }
}
async function watchAction(button){
  const {act,run}=button.dataset
  if(act==='watchmetrics')return watchPage(highlight)
  if(act==='watchmetric'){
    const key=button.dataset.key
    metricOpen=metricOpen===key?'':key
    const root=button.closest('.goal-metrics')
    root.innerHTML=goalMetrics(metricReport)
    root.querySelector(`[data-key="${key}"]`)?.focus({preventScroll:true})
    return
  }
  if(act==='watchmore'){watchLimit+=50;return watchPage()}
  if(act==='resolve'){
    panel.innerHTML=`<div class="ptop"><h2>记录人工处理</h2>${btn('close','关闭','X')}</div><div class="settingsbody">
      <p>原始记录保持不变。此项会单独计入人工处理，后续停止复查。</p>
      <textarea id="handlingNote" maxlength="500" placeholder="写下核对结果或停止跟进的原因" aria-label="处理说明"></textarea>
      <button class="primary" data-act="watchresolve" data-run="${run}">确认记录</button></div>`
    panel.showModal()
    $('#handlingNote').focus()
    return
  }
  button.disabled=true
  try{
    if(act==='watchresolve'){
      const note=$('#handlingNote').value.trim()
      if(!note)return tip('请填写处理说明')
      await request('watch_handled',{run,note})
      panel.close()
    }else if(act==='watchnow'){
      await request('watch_check')
    }else{
      const enabled=act==='watchstart'
      const period=enabled?Number($('#watchPeriod').value):monitor.period
      const hours=enabled?Number($('#watchHours').value)||null:null
      await request('watch_set',{enabled,period,hours,version:monitor.version})
    }
    tip({watchstart:'已开启本地值守',watchstop:'已暂停后台检查',watchnow:'本地检查完成',watchresolve:'已记录处理说明'}[act])
  }finally{button.disabled=false;await refresh(true)}
}

// The shelf has an independent revision. Never carry a preview, draft or
// version selection from one item into another.
let refreshShelf
const shelfFolders={delivery:'正式交付',design:'设计资料',tests:'测试验证',evidence:'证据材料',process:'过程材料'}
const shelfKinds={answer:'分析答复',review:'复核报告',evidence:'协作证据',process:'过程记录'}
// Explicit local commands only. Unrecognized requests must never be forwarded
// to a CLI or silently broaden a single correction into a standing rule.
function parseShelfCommand(input){
  const text=input.slice(3).replace(/\s/g,'').replace(/[。！]$/,'')
  const file=s=>s.includes('答复')?'answer':'review'
  let m=text.match(/^(锁定|解锁|归档|恢复)(?:这份|当前)?(分析答复|答复|复核报告)$/)
  if(m)return {action:['锁定','解锁'].includes(m[1])?'lock':'archive',key:file(m[2]),value:['锁定','归档'].includes(m[1])}
  m=text.match(/^(?:采用|切换到)(分析答复|答复|复核报告)[vV]([1-9][0-9]{0,8})$/)
  if(m)return {action:'adopt',key:file(m[1]),version:Number(m[2])}
  m=text.match(/^(以后|今后)?(?:把|将)?(复核报告|分析答复|答复)(?:都|统一)?(?:放到|放入|归入|移到)(正式交付|设计资料|测试验证|证据材料|过程材料)(?:目录)?$/)
  if(m){
    const folder=Object.keys(shelfFolders).find(k=>shelfFolders[k]===m[3])
    if(m[1])return m[2]==='复核报告'?{rule:{folder}}:null
    return {action:'folder',key:file(m[2]),folder}
  }
  m=text.match(/^(?:把)?(?:过程文件|过程记录)(7|30|90)天后(?:自动)?归档$/)
  if(m)return {rule:{days:Number(m[1])}}
  if(/^(过程文件|过程记录)只手动归档$/.test(text))return {rule:{days:0}}
  if(/^(新版手动确认|新版自动采用)$/.test(text))return {rule:{mode:text.includes('手动')?'confirm':'auto'}}
  if(/^撤销(?:上一次|上次)?整理$/.test(text))return {action:'undo'}
  return null
}
function shelfCommand(scope,input){
  const intent=parseShelfCommand(input)
  const help=['锁定答复','采用复核报告 v1','把复核报告放到设计资料','以后复核报告都放到测试验证','过程文件 30 天后归档','新版手动确认','撤销上次整理']
  const list=items.filter(i=>scope==='home'?i.state!=='draft':i.id===scope)
  panel.innerHTML=`<div class="ptop"><h2>整理成果</h2>${btn('close','关闭','X')}</div><div class="settingsbody shelf-command">
    <small>本地指令 · 不调用模型</small>
    ${intent?`<h3>${esc(input.slice(3).trim())}</h3>
      <label class="shelf-field">适用事项<select id="commandItem"><option value="">请选择一个事项</option>${list.map(i=>`<option value="${esc(i.id)}">${i.archived?'[已归档] ':''}${esc(i.title)} · ${fmt(i.updated)}</option>`).join('')}</select></label>
      <div class="shelf-box" id="commandImpact" role="status">${list.length?'确认事项后查看变更范围。':'完成一次分析后即可管理成果。'}</div>
      <div class="shelf-row"><button class="primary" id="commandApply" disabled>确认整理</button><button class="soft" data-act="close">取消</button></div>`:
      `<p>${input.length>3?'未识别这条指令，未更改任何文件。':'选择示例填入输入框，发送后先查看影响范围。'}</p>
      <div class="shelf-row">${help.map((s,i)=>`<button class="soft" data-example="${i}">${s}</button>`).join('')}</div>`}
    </div>`
  panel.showModal()
  if(!intent){
    panel.querySelectorAll('[data-example]').forEach(b=>b.onclick=()=>{panel.close();fillDraft('/整理 '+help[b.dataset.example])})
    return
  }
  const picker=$('#commandItem'),out=$('#commandImpact'),apply=$('#commandApply')
  let serial=0,plan
  picker.onchange=async()=>{
    const step=++serial,id=picker.value
    apply.disabled=true
    out.textContent=id?'正在核对版本…':'请选择一个事项。'
    if(!id)return
    try{
      const state=await request('artifacts',{id})
      const f=state.files.find(f=>f.key===intent.key)
      let summary,change=intent
      if(intent.rule){
        const rules={...state.rules,...intent.rule}
        if(Object.entries(intent.rule).every(([k,v])=>state.rules[k]===v))throw Error('当前规则已符合这项要求。')
        const {token}=await request('artifact_preview',{id,revision:state.revision,rules,existing:false})
        change={action:'rules',rules,existing:false,token}
        summary='只调整本事项今后生成的成果。已有文件和人工指定的归类保持不变。'
      }else if(intent.action==='undo'){
        if(!state.undo)throw Error('没有可撤销的整理操作。')
        summary='撤销本事项最近的整理 · '+state.history.find(e=>e.seq===state.revision)?.title+'。保留所有版本。'
      }else{
        if(!f)throw Error('此事项还没有对应的成果。')
        if(f.archived&&!(intent.action==='archive'&&!intent.value))throw Error('文件已归档，请先恢复。')
        if(f.locked&&['archive','folder'].includes(intent.action))throw Error('文件已锁定，请先解锁。')
        if(intent.action==='adopt'&&!f.versions.some(v=>v.version===intent.version))throw Error('此版本不存在。')
        if((intent.action==='lock'&&f.locked===intent.value)||(intent.action==='archive'&&f.archived===intent.value))throw Error('文件已是该状态。')
        summary='仅调整 '+f.name+' · '+(f.current?'当前 v'+f.current:'暂无采用版')+'。'+
          (intent.action==='adopt'?'采用后将锁定此版本。':intent.action==='folder'?'该成果的后续版本沿用此归类。':'保留文件与历史版本。')
      }
      if(step!==serial)return
      plan={id,revision:state.revision,change}
      out.textContent=summary
      apply.disabled=false
    }catch(e){if(step===serial)out.textContent=e.message}
  }
  if(scope!=='home'){picker.value=scope;picker.disabled=true;picker.onchange()}
  apply.onclick=async()=>{
    apply.disabled=picker.disabled=true
    try{
      await request('artifact_change',plan)
      if(drafts.get(scope)?.trim()===input)drafts.delete(scope)
      if(apply.isConnected&&panel.open){panel.close();location.hash='artifacts/'+plan.id}
      tip('已整理，可在成果库查看记录')
    }catch(e){out.textContent=e.message+' 请重新打开指令核对。';picker.disabled=scope!=='home'}
  }
}
const fileSize=n=>n<1024?n+' B':n<1048576?(n/1024).toFixed(1)+' KB':(n/1048576).toFixed(1)+' MB'
const fileIcon=f=>`<span class="shelf-icon kind-${esc(f.kind)}" aria-hidden="true">${icon(({answer:'MessageCircle',review:'CircleCheck',evidence:'BookOpen',process:'History'})[f.kind]||'FileText',17)}</span>`
const shelfButton=(action,text,style='soft',disabled=false)=>`<button data-shelf="${action}" class="${style}" ${disabled?'disabled':''}>${text}</button>`
function shelfSelect(id,label,options,current){
  return `<label class="shelf-field">${label}<select id="${id}">${Object.entries(options).map(([value,text])=>
    `<option value="${value}" ${value===String(current)?'selected':''}>${esc(text)}</option>`).join('')}</select></label>`
}
function shelfDetails(file,version,confirm,id){
  const {current,locked,latest,archived,pending,kind,versions}=file
  const v=versions.find(entry=>entry.version===version)
  const currentName=current?'当前版 v'+current:'暂无采用版'
  const heading=`<div class="shelf-identity">${fileIcon(file)}<div><h3>${esc(file.name)}</h3><small>${shelfKinds[kind]} · ${versions.length} 个版本</small></div></div>`
  if(confirm)return heading+`<div class="shelf-box">
    <b>${currentName} → 采用 v${version}</b>
    <div>${esc(v.title)} · ${fmt(v.at,true)}</div>
    <p>采用后会锁定这个版本。新版本仍可生成，历史文件和已导出的副本不变。</p>
    <div class="shelf-row">${shelfButton('adopt','确认采用 v'+version,'primary')}${shelfButton('cancel','返回')}</div></div>`
  const versionLabel=n=>n===current?'当前版':n===latest&&pending?'待确认':'历史'
  const versionsList=`<label class="shelf-field">查看版本<select id="shelfVersion">${[...versions].sort((a,b)=>b.version-a.version).map(entry=>
    `<option value="${entry.version}" ${entry.version===version?'selected':''}>v${entry.version} · ${versionLabel(entry.version)} · ${fmt(entry.at)}</option>`).join('')}</select></label>`
  const folder=locked||archived?`<div class="shelf-row split"><span>归属目录</span><b>${shelfFolders[file.folder]}</b></div>`:
    shelfSelect('shelfFolder','本成果的归类',{auto:file.manual?'恢复自动归类':'按规则 · '+shelfFolders[file.folder],...shelfFolders},file.manual?file.folder:'auto')
  const reason=archived?'归档仅收起文件，仍可查看和导出。':locked?'已锁定，自动整理会跳过此文件。解锁后可改归类。':
    file.manual?'已人工指定目录，不受后续归类规则影响。':kind==='review'?'按本事项的复核报告规则归类。':'根据生成任务的用途自动归类。'
  const retention=kind==='process'&&!archived&&!locked?(file.keep?'已手动恢复，暂停自动归档。':
    file.days?'预计 '+fmt(file.at+file.days*86400000,true)+' 归档。':'仅手动归档。'):''
  return heading+`<div class="shelf-box">
    <div class="shelf-row split"><b>${currentName}</b>${archived?'<span>已归档</span>':shelfButton('lock',locked?'已锁定 · 解锁':'锁定','shelf-linkbtn')}</div>
    ${pending?`<div class="shelf-warning">v${latest} 等待确认 · ${locked?'当前成果已锁定':file.awaiting?'原答复需要人工裁决':'尚未自动采用'}</div>`:''}
    ${versions.length>1||pending?versionsList:''}
    <div class="shelf-sub">${fmt(v.at,true)} · ${esc(selectedName(v.provider))} · ${fileSize(v.bytes)}</div>
    <div class="shelf-row">${shelfButton('read',icon('FileText',15)+'查看内容')}${shelfButton('export',icon('Download',15)+(current?'导出当前版 v'+current:'导出 v'+version))}${current&&version!==current?shelfButton('export-version','导出'+(pending&&version===latest?'候选':'历史')+'版 v'+version,'shelf-linkbtn'):''}</div>
    ${version!==current&&!archived?`<div class="shelf-row">${shelfButton('preview','采用 v'+version,'primary')}${pending&&version===latest?shelfButton('defer',current?'继续用 v'+current:'保留为历史'):''}</div>`:''}
    <details class="shelf-meta"><summary>${icon('Fingerprint',15)} 版本来源与摘要</summary>
      <div>${esc(v.title)}</div><a href="#item/${esc(id)}/event/${v.seq}">查看记录 #${v.seq} ${icon('ArrowUpRight',13)}</a>
      <div>运行编号 ${esc(v.run)}</div><code>SHA-256 ${esc(v.digest)}</code></details></div>
    ${folder}<p class="shelf-sub">${reason}${retention}</p>
    <div class="shelf-bottom shelf-row">${shelfButton('archive',icon(archived?'ArchiveRestore':'Archive',15)+(archived?'恢复文件':'移入归档'),'soft',locked&&!archived)}
      ${file.keep&&!locked&&!archived&&kind==='process'?shelfButton('resume','恢复自动归档','shelf-linkbtn'):''}</div>`
}
function shelfRules(rules){
  return `<section class="shelf-columns"><div class="shelf-options">
    <h3>仅管理本事项</h3>
    ${shelfSelect('shelfTo','复核报告放入',shelfFolders,rules.folder)}
    ${shelfSelect('shelfMode','分析答复与复核报告生成新版时',{auto:'自动采用未锁定的新版',confirm:'保留候选，等我确认'},rules.mode)}
    ${shelfSelect('shelfDays','过程记录保留在当前列表的时间',{7:'自生成起 7 天',30:'自生成起 30 天',90:'自生成起 90 天',0:'只手动归档'},rules.days)}
    <label class="shelf-check"><input id="shelfExisting" type="checkbox">同时整理已有文件</label></div>
    <aside class="shelf-pane"><h3>变更预览</h3><div id="shelfImpact" aria-live="polite"></div><div class="shelf-row">
    ${shelfButton('save','保存规则','primary',true)}${shelfButton('files','取消')}</div></aside></section>`
}
function shelfList(files,key,limit){
  const groups=[['待你确认',f=>!f.archived&&f.pending],['已整理',f=>!f.archived&&!f.pending],['已归档',f=>f.archived]]
  return groups.map(([label,test])=>{
    const group=files.filter(test)
    if(!group.length)return ''
    const visible=group.filter((f,i)=>i<limit||f.key===key)
    return `<h3 class="shelf-group">${label} · ${group.length}</h3>`+visible.map(f=>{
      const title=f.kind==='answer'?f.versions.find(v=>v.version===(f.current||f.latest))?.title:''
      const name=title||f.name.replace(/\.(json|md)$/i,'')
      const mark=f.archived?'已归档':f.pending?'v'+f.latest+' 待确认':f.current?'v'+f.current:'历史'
      return `<button class="shelf-file" data-file-key="${esc(f.key)}" data-kind="${esc(f.kind)}" aria-pressed="${f.key===key}">
        ${fileIcon(f)}<span class="shelf-name"><b title="${esc(f.name)}">${esc(name)}</b>
        <small>${shelfFolders[f.folder]} · ${f.locked?'已锁定':f.manual?'人工指定':'自动归类'} · ${fmt(f.at)}</small></span>
        <span class="shelf-mark ${f.pending&&!f.archived?'wait':''}">${mark}</span></button>`
    }).join('')+(group.length>visible.length?shelfButton('more','再显示 '+Math.min(40,group.length-visible.length)+' 份','shelf-linkbtn'):'')
  }).join('')
}
async function artifactShelf(requested,nav){
  document.title='成果库 · MixWork'
  const id=requested||items.find(i=>i.state!=='draft')?.id||items[0]?.id
  if(!id){
    page.innerHTML=top('成果库')+empty('还没有成果','<a href="#home">发起一次分析</a>')
    return
  }
  if(!requested)history.replaceState(null,'','#artifacts/'+id)
  page.innerHTML=top('成果库',`<a class="soft" href="#item/${esc(id)}">${icon('MessageCircle',16)}打开事项</a>`)+
    `<div class="scroll"><section id="shelf" aria-label="本地成果">
      <div class="shelf-head">${icon('Layers3',20)}<select id="shelfItem" aria-label="选择成果事项"></select>
        <label class="shelf-search">${icon('Search',16)}<input type="search" id="shelfSearch" aria-label="搜索本事项的成果正文" placeholder="搜索正文，含历史版" maxlength="96" disabled></label>
      </div>
      <div id="shelfHits" aria-live="polite" hidden></div>
      <div id="shelfContent" class="shelf-content"><p class="loading">正在打开成果库…</p></div>
    </section></div>`
  const shelf=$('#shelf'),content=$('#shelfContent'),picker=$('#shelfItem')
  const search=$('#shelfSearch'),hits=$('#shelfHits')
  let timer,searchSerial=0
  function searchVersions(){
    const query=search.value.trim(),token=++searchSerial
    clearTimeout(timer)
    hits.hidden=!query
    if(!query){hits.replaceChildren();return}
    hits.textContent='正在搜索本事项…'
    timer=setTimeout(async()=>{
      if(!alive())return
      try{
        const result=await request('artifact_search',{id,query})
        if(!alive()||token!==searchSerial)return
        const matches=result.hits.map(hit=>{
          const f=state.files.find(f=>f.key===hit.key)
          if(!f||!f.versions.some(v=>v.version===hit.version))return ''
          const status=f.archived?'已归档':f.current===hit.version?'当前版':f.pending&&f.latest===hit.version?'待确认':'历史版'
          return `<button class="shelf-hit" data-file-key="${esc(f.key)}" data-version="${hit.version}"><b>${esc(f.name)} · v${hit.version} · ${status}</b><span>${esc(hit.snippet)}</span></button>`
        }).join('')
        hits.innerHTML=`<div class="shelf-row split"><small>${result.more?'仅显示最近 40 条，请缩小范围':matches?'匹配 '+result.hits.length+' 个版本':'未找到匹配的正文'}</small>${shelfButton('clear-search','清除','shelf-linkbtn')}</div>`+matches
      }catch(e){if(token===searchSerial)hits.textContent=e.message}
    },220)
  }
  search.addEventListener('input',searchVersions)
  let state,key,version,rulePlan,confirm=false,section='files',saving=false,serial=0,limit=40
  const file=()=>state.files.find(f=>f.key===key)
  const alive=()=>nav===navVersion&&shelf.isConnected
  function choose(f){
    key=f?.key
    version=f?.pending?f.latest:f?.current||f?.latest
    confirm=false
  }
  function form(){
    return {rules:{folder:$('#shelfTo').value,mode:$('#shelfMode').value,days:Number($('#shelfDays').value)},existing:$('#shelfExisting').checked}
  }
  async function preview(){
    const out=$('#shelfImpact'),save=content.querySelector('[data-shelf=save]')
    const token=++serial,params=form()
    rulePlan=null
    save.disabled=true
    out.textContent='正在核对影响范围…'
    try{
      const {changes,skipped,token:planToken}=await request('artifact_preview',{id,revision:state.revision,...params})
      if(token!==serial||!out.isConnected)return
      rulePlan={...params,token:planToken}
      const updates=changes.map(line=>`<p>${esc(line)}</p>`).join('')
      out.innerHTML=`<div class="shelf-box">${params.existing?updates||'没有需要调整的已有文件。':'仅对后续生成的文件生效。'}
        ${skipped&&params.existing?`<small>跳过 ${skipped} 份文件</small>`:''}</div>`
      const changed=Object.entries(params.rules).some(([k,v])=>v!==state.rules[k])
      save.disabled=!changed&&(!params.existing||!changes.length)
      save.textContent=params.existing?'保存并整理':'保存后续规则'
    }catch(e){if(token===serial&&out.isConnected)out.textContent=e.message}
  }
  function render(){
    const f=file()
    const tabs=[['files','成果文件'],['rules','整理规则'],['history','操作记录']]
    let body
    if(section==='rules')body=shelfRules(state.rules)
    else if(section==='history')body=`<div class="shelf-log">${state.history.map(e=>
      `<a href="#item/${esc(id)}/event/${e.seq}"><small>${fmt(e.at,true)} · ${esc(selectedName(e.actor))}</small>
       <b>${esc(e.title)}</b>${esc(e.detail)}</a>`).join('')||empty('还没有整理记录')}</div>`
    else body=(state.missing?`<div class="shelf-backfill">有 ${state.missing} 轮历史答复未收录。${shelfButton('backfill','收录 '+Math.min(30,state.missing)+' 轮')}</div>`:'')+
      (f?`<section class="shelf-columns"><div class="shelf-list">${shelfList(state.files,key,limit)}</div>
        <aside class="shelf-pane">${shelfDetails(f,version,confirm,id)}</aside></section>`:empty('本事项还没有成果','完成分析后，本地会自动收录答复与过程记录。'))
    content.innerHTML=`<nav aria-label="成果管理">${tabs.map(([action,label])=>`<button data-shelf="${action}" aria-pressed="${action===section}">${label}</button>`).join('')}
      ${shelfButton('undo',icon('RotateCcw',14)+'撤销整理','shelf-linkbtn',!state.undo||section==='rules')}</nav>
      ${body}<footer>${state.files.length} 份成果 · ${state.files.reduce((n,f)=>n+f.versions.length,0)} 个版本<span>归档保留文件和历史引用</span></footer>`
    if(section==='rules')preview()
  }
  function sync(data){
    const prior=state&&file()
    state=data
    search.disabled=false
    if(search.value)searchVersions()
    const f=file()
    if(!f)choose(state.files.find(f=>!f.archived&&f.pending)||state.files.find(f=>!f.archived)||state.files[0])
    else if(f.latest!==prior.latest||f.current!==prior.current||f.pending!==prior.pending)choose(f)
    confirm=false
    render()
  }
  refreshShelf=async()=>{
    const all=items.map(i=>`<option value="${esc(i.id)}" ${i.id===id?'selected':''}>${i.archived?'[已归档] ':''}${esc(i.title)}</option>`).join('')
    if(picker.innerHTML!==all)picker.innerHTML=all
    try{
      const data=await request('artifacts',{id})
      if(!alive()||saving||state&&data.revision<state.revision)return
      if(state&&data.revision===state.revision){
        // An export appends a journal entry without changing the rules or version.
        if(data.history[0]?.seq>state.history[0]?.seq){state.history=data.history;if(section==='history')render()}
        return
      }
      if(section==='rules'&&state)tip('已有新成果或整理记录，规则已刷新，请重新核对')
      sync(data)
    }catch(e){
      if(!alive())return
      if(!state)content.innerHTML=empty('无法打开成果库',esc(e.message)+shelfButton('retry','重试'))
      else tip(e.message)
    }
  }
  async function update(change){
    if(saving)return
    saving=true
    content.inert=true
    try{
      const data=await request('artifact_change',{id,revision:state.revision,change})
      if(!alive())return
      section='files'
      sync(data)
      tip(({rules:'本事项的规则已保存',undo:'已撤销上一次整理',backfill:'已收录历史答复',adopt:'已采用并锁定版本'})[change.action]||'已更新成果')
    }catch(e){
      if(alive()){tip(e.message);render()}
    }finally{
      saving=false
      content.inert=false
      if(alive())await refreshShelf()
    }
  }
  shelf.addEventListener('change',e=>{
    const control=e.target
    if(control===picker){location.hash='artifacts/'+picker.value;return}
    if(section==='rules'){preview();return}
    if(control.id==='shelfVersion'){version=Number(control.value);render()}
    if(control.id==='shelfFolder')update({action:'folder',key,folder:control.value})
  })
  shelf.addEventListener('click',async e=>{
    const b=e.target.closest('button')
    if(!b||saving)return
    const action=b.dataset.shelf
    if(action==='clear-search'){search.value='';searchVersions();search.focus();return}
    if(action==='retry')return refreshShelf()
    if(b.hasAttribute('data-file-key')){
      choose(state.files.find(f=>f.key===b.dataset.fileKey))
      if(b.dataset.version){
        version=Number(b.dataset.version)
        section='files'
        search.value=''
        searchVersions()
      }
      render()
      if(content.clientWidth<700)content.querySelector('.shelf-pane').scrollIntoView({block:'start'})
      return
    }
    const f=file()
    switch(action){
      case 'files':case 'rules':case 'history':section=action;confirm=false;render();return
      case 'more':limit+=40;render();return
      case 'cancel':case 'preview':confirm=action==='preview';render();return
      case 'save':if(rulePlan)return update({action:'rules',...rulePlan});return
      case 'undo':case 'backfill':return update({action})
      case 'lock':return update({action,key,value:!f.locked})
      case 'archive':return update({action,key,value:!f.archived})
      case 'resume':case 'defer':return update({action,key})
      case 'adopt':return update({action,key,version})
      case 'read':case 'export':case 'export-version':{
        b.disabled=true
        try{
          const output=await request(action==='read'?'artifact_read':'artifact_export',{id,key,version:action==='export'&&f.current?f.current:version})
          if(action!=='read'){
            tip('已保存到'+(output.local?'Artifacts':'下载目录')+' · '+output.file)
            if(alive())await refreshShelf()
          }
          else if(b.isConnected&&!panel.open){
            panel.innerHTML=`<div class="ptop"><h2>${esc(f.name)} · v${version}</h2>${btn('close','关闭','X')}</div><pre class="shelf-read"></pre>`
            panel.querySelector('pre').textContent=output.body
            panel.showModal()
          }
        }catch(err){tip(err.message)}
        finally{b.disabled=false}
      }
    }
  })
  await refreshShelf()
}

let refreshAbilities,abilityFilter
const abilityTypes={all:'全部',agent:'成员',skill:'技能',tool:'工具'}
function abilityRow(type,title,status,description,link='',quiet=false){
  const symbol={agent:'Bot',skill:'Sprout',tool:'Cable'}[type]
  return `<div class="ability-row ${type}">
    <span class="ability-symbol" title="${abilityTypes[type]}">${icon(symbol,17)}</span>
    <div><div class="ability-name"><strong>${esc(title)}</strong><small class="${quiet?'quiet':''}">${esc(status)}</small></div>
      <p>${esc(description)}</p></div>${link}</div>`
}
function abilityScope(scope,filter){
  const {id,title,goalState,archived,teams,sources}=scope
  const show=kind=>filter==='all'||filter===kind
  const href=`#item/${esc(id)}`
  const record=(seq,label='查看记录')=>`<a href="${href}/event/${seq}">${label} ${icon('ArrowUpRight',13)}</a>`
  const content=teams.map(t=>{
    const rows=[]
    const service=models.some(p=>p.id===t.actor&&structuredModel(p))?'':' · 服务当前不可用'
    if(show('agent')){
      for(const m of t.roster){
        const source=m.tool?.startsWith('source')&&sources.find(c=>c.head===m.evidence)?.label
        rows.push(abilityRow('agent',m.key,teamStates[m.status],
          [m.focus,teamSkills[m.skill],source||teamTools[m.tool],m.adjustment,m.reason].filter(Boolean).join(' · '),
          '',['sleeping','retired'].includes(m.status)))
      }
      if(t.reserve)rows.push(abilityRow('agent',t.reserve,'候补','本轮无需补位，未调用','',true))
    }
    if(show('skill')){
      for(const s of t.skills){
        const stop=archived||busy(scope)?'':`<button data-act="skill-stop" data-reusable="${!!s.reusable}" data-item="${esc(id)}" data-actor="${esc(t.actor)}" data-revision="${t.revision}" data-origin="${s.origin}" data-name="${esc(s.name)}">停用</button>`
        rows.push(abilityRow('skill',s.name,s.passed===s.required?'已启用':`试用 ${s.passed} / ${s.required}`,
          s.part==='pair'?pairOrigin(s)+s.focus:[s.fieldMatch?'按字段精确核对':'',s.focus,skillPart[s.part],teamSkills[s.skill]].filter(Boolean).join(' · '),
          `<div class="ability-actions">${record(s.origin,'学习依据')}${stop}</div>`))
      }
    }
    if(show('tool')&&t.references)rows.push(`<div class="ability-change">${icon('Cable',15)}<span>已跨来源对照编号，复核保留 ${t.references} 条线索。实际结果仍需核实。</span></div>`)
    const change=show('skill')&&t.change
    const latest=change&&[change.name,change.action==='stopped'?'已手动停用':skillActions[change.action],change.reason].filter(Boolean).join(' · ')
    if(!rows.length&&!latest&&filter!=='all')return ''
    return `<div class="ability-team"><div class="ability-meta"><span>${esc(selectedName(t.actor))} · 第 ${t.round} 轮${service}</span>${record(t.seq,'协作记录')}</div>
      ${rows.join('')}${latest?`<div class="ability-change">${icon('History',14)}<span>${esc(latest)}</span>${t.revision!==t.seq?record(t.revision,'停用记录'):''}</div>`:!rows.length?'<p>本轮直接完成，无需保留成员或技能。</p>':''}</div>`
  }).join('')
  const tools=show('tool')?sources.map(c=>{
    const ready=c.enabled&&c.health==='ok'&&c.head
    const active=['active','running'].includes(goalState)&&!archived
    const label=!c.enabled?'已暂停':c.health==='error'?'读取异常':!ready?'等待材料':!active?'暂不分配':'按需可用'
    const users=ready?teams.flatMap(t=>t.roster.filter(m=>m.evidence===c.head&&m.tool?.startsWith('source')).map(m=>m.key)):[]
    const kind={inbox:'接收箱',file:'本机文件',workspace:'本机统计'}[c.kind]
    return abilityRow('tool',c.label,label,[kind,'仅读取本来源快照',users.length&&'上次使用成员 '+users.join('、')].filter(Boolean).join(' · '),
      ready?record(c.head,'来源记录'):'',!ready||!active)
  }).join(''):''
  const previous=scope.previous&&filter!=='tool'?`<p>依据或来源已变化，下次协作会重新安排。${record(scope.previous,'上次协作')}</p>`:''
  if(!content&&!tools&&!previous&&filter!=='all')return ''
  return `<article class="ability-card"><header><a href="${href}">${icon(goalState?'Orbit':'MessageCircle',16)}<strong>${esc(title)}</strong>${icon('ChevronRight',15)}</a>
    <small>${archived?'已归档':goalStatus[goalState]||'对话'}</small></header>
    ${content}${previous}${!content&&!tools&&!previous?'<p>还没有协作记录，系统会按任务需要安排成员。</p>':''}
    ${goalState&&show('tool')?`<div class="ability-meta">只读工具${archived||goalState==='done'?'':`<a href="${href}/channels">管理来源 ${icon('ChevronRight',14)}</a>`}</div>${tools||'<p>接入来源后自动配好，无需单独配置工具。</p>'}`:''}</article>`
}
async function abilitiesPage(id,nav){
  document.title='能力库 · MixWork'
  page.innerHTML=top('能力库')+`<div class="scroll"><section id="abilities">
    <div class="shelf-head">${icon('Shapes',20)}<select id="abilityItem" aria-label="选择能力范围"></select></div>
    <nav aria-label="能力类型">${Object.entries(abilityTypes).map(([k,v])=>`<button data-ability="${k}">${v}</button>`).join('')}</nav>
    <p id="abilityHint"></p><div id="abilityList"><p class="loading">正在读取能力…</p></div></section></div>`
  const root=$('#abilities'),list=$('#abilityList'),picker=$('#abilityItem')
  let state,filter=abilityFilter||'all',offset=0,serial=0
  const draw=()=>{
    root.querySelectorAll('[data-ability]').forEach(b=>b.setAttribute('aria-pressed',String(b.dataset.ability===filter)))
    $('#abilityHint').textContent={
      all:'按事项自动管理。系统按需组建团队、验证技能，并为已授权的来源配好只读工具。',
      agent:'成员（Agent）按任务加入。多次提供有效证据的成员会继续跟进，任务结束后自动退出。',
      skill:'系统会学习如何筛选记录、核对两份清单。借来的方法也要在本目标验证两次，结果不符会自动撤回。',
      tool:'工具（MCP）只读取已授权的材料。来源更新时自动跟随，暂停后不再分配。'
    }[filter]
    if(!state)return
    const content=state.scopes.map(s=>abilityScope(s,filter)).join('')
    const builtin=[...state.methods.map(([key,text])=>['skill',teamSkills[key],text]),...state.tools.map(([key,text])=>['tool',teamTools[key],text])]
      .filter(([type])=>filter==='all'||filter===type)
    const open=root.querySelector('details')?.open
    const noData=filter==='all'&&!offset&&!id?'在对话中开启自主协作，或新建长期目标。系统会按需要安排，无需先配置。':'当前范围内暂无相关记录。'
    list.innerHTML=(content||`<div class="ability-card"><p>${noData}</p></div>`)+
      (offset||state.more?`<footer>${offset?'<button data-page="-1">上一页</button>':''}第 ${1+offset/state.pageSize} 页${state.more?'<button data-page="1">下一页</button>':''}</footer>`:'')+
      (builtin.length?`<details class="ability-card" ${open?'open':''}><summary>内置能力 · ${builtin.length} 项</summary>${builtin.map(([type,name,text])=>abilityRow(type,name,'按需使用',text,'',true)).join('')}</details>`:'')
  }
  picker.onchange=()=>{location.hash=picker.value?'abilities/'+picker.value:'abilities'}
  root.onclick=e=>{
    const button=e.target.closest('button')
    if(button?.dataset.ability){abilityFilter=filter=button.dataset.ability;draw()}
    if(button?.dataset.page)refreshAbilities(offset+state.pageSize*Number(button.dataset.page))
    if(button?.hasAttribute('data-retry'))refreshAbilities()
  }
  refreshAbilities=async(next=offset)=>{
    const requestId=++serial
    try{
      const result=await request('abilities',{id,offset:next})
      if(nav!==navVersion||requestId!==serial)return
      if(!result.scopes.length&&next>0)return refreshAbilities(0)
      const scopes=items.filter(i=>i.channel!=='skill_demo')
      // A direct link can load before the sidebar catches up with a new goal.
      if(id&&!scopes.some(i=>i.id===id))scopes.push(...result.scopes.filter(i=>i.id===id))
      const choices='<option value="">全部未归档事项</option>'+scopes.map(i=>`<option value="${esc(i.id)}">${i.archived?'已归档 · ':''}${esc(i.title)}</option>`).join('')
      if(picker.innerHTML!==choices)picker.innerHTML=choices
      picker.value=id||''
      if(next!==offset)root.parentElement.scrollTop=0
      state=result;offset=next;draw()
      scheduleMemory(Math.min(...state.scopes.map(s=>s.next).filter(Number.isFinite)),()=>refreshAbilities())
    }catch(err){
      if(nav!==navVersion||requestId!==serial)return
      state=null
      list.innerHTML=`<p role="alert">${esc(err.message)} <button data-retry>重试</button></p>`
    }
  }
  draw()
  await refreshAbilities()
}

let refreshMemory,memoryTimer
const memoryStatus={active:'有效',stale:'待核验',conflict:'有冲突',stopped:'已停用',replaced:'已取代'}
const memoryMethod={manual:'本人提供',input:'原始输入',decision:'人工裁决',goal_signal:'目标观察'}
const memoryLabel=x=>x.check&&x.status==='stale'?'来源有变':x.status==='active'&&x.reviewAt&&x.reviewAt<=Date.now()?'临近复核':memoryStatus[x.status]
const memorySubjectKey=s=>s.replace(/\s+/gu,'').toLowerCase()
const memoryKind={fact:'事实',rule:'规则'}
const memorySource=(id,seq)=>`<a class="shelf-linkbtn" href="#item/${esc(id)}/event/${seq}">查看原文 #${seq} ${icon('ArrowUpRight',13)}</a>`
function memoryDetails(entry,state){
  const {subject,value,kind,status,source,method,verified,expires,lastUsed,uses,reason}=entry
  const canStop=!state.archived&&['active','stale','conflict'].includes(status)
  const check=entry.check
  const observed=entry.channel?'跟踪渠道 · '+entry.channel:entry.tracked?(method==='input'?'跟踪对话字段':'跟踪文件字段'):memoryMethod[method]
  const changes={
    changed:'原文已有新值。旧值已暂停，确认后才会采用新值。',
    returned:'原值再次出现。请确认它仍然适用。',
    unavailable:'缺少当前快照。请检查渠道是否可读，或等待新材料。',
    missing:'当前材料中找不到这个字段。请核对名称，或停用不再需要的记忆。',
    ambiguous:'同名字段重复、为空或内容过长。请在原文中保留一条明确的值。'
  }
  const control=(action,label,style='primary')=>`<button class="${style}" data-memory="${action}" ${state.busy&&action!=='stop'?'disabled':''}>${label}</button>`
  const explanation={
    active:memoryLabel(entry)==='临近复核'?'已进入有效期最后四分之一。作重要判断前，请先核对最新材料。':kind==='fact'?'到期后暂停使用。引用不会延长有效期。':'持续有效，直到停用、被取代或发生冲突。',
    stale:check?changes[check.condition]:entry.sourceValid?'有效期已过。请用最新依据重新核验。':entry.tracked?'来源已变更、已停用或目标授权失效，暂停使用。':'观察来源已变化，暂停使用。请核对当前材料后重新登记。',
    conflict:'同一主题有不同说法，已暂停使用。核对后选定一条。',
    stopped:'已停止使用，保留原始记录。',replaced:'仅供回溯，后续不会使用。'
  }
  return `<div class="shelf-row split"><h3>${esc(subject)}</h3><span class="memory-mark ${memoryLabel(entry)==='临近复核'?'stale':status}">${memoryLabel(entry)}</span></div>
    ${check?`<div class="memory-diff">
      <div><span>此前记录</span><strong class="memory-value">${esc(value)}</strong></div>
      <div><span>${check.value?'最近观察':'复查结果'}</span><strong class="memory-value">${esc(check.value||({missing:'字段已移除',ambiguous:'无法确定唯一值',unavailable:'来源不可读'}[check.condition]))}</strong></div>
      <footer><time>${fmt(check.at,true)}</time>${memorySource(state.id,check.source)}</footer>
    </div>`:`<p class="memory-value">${esc(value)}</p>`}
    <div class="shelf-box">
      <div class="shelf-row split"><b>${memoryKind[kind]} · ${esc(observed)}</b>${memorySource(state.id,source)}</div>
      <dl class="memory-times"><dt>上次核验</dt><dd>${fmt(verified,true)}</dd>
        ${expires?`<dt>到期时间</dt><dd>${fmt(expires,true)}</dd>`:''}
        <dt>最近使用</dt><dd>${lastUsed?fmt(lastUsed,true)+' · '+uses+' 次':'尚未使用'}</dd></dl>
      ${reason?`<div class="shelf-sub memory-value">依据 · ${esc(reason)}</div>`:''}
    </div>
    <p class="${['stale','conflict'].includes(status)?'shelf-warning':'shelf-sub'}">${explanation[status]}</p>
    ${canStop?`<div class="shelf-row shelf-bottom">
      ${status==='conflict'?control('resolve','选用这条'):entry.canReplace?control('replace','核对并采用'):kind==='fact'&&entry.sourceValid?control('verify','重新核验'):''}
      ${control('stop','停用','soft')}</div>`:''}`
}
const memoryDays=()=>[1,7,30,90].map(d=>`<option value="${d}" ${d===7?'selected':''}>${d} 天</option>`).join('')
const managementNotice='首次保存会开启记忆管理。请把仍需遵循的旧裁决另存为规则。仅当前主服务直接接收记忆，其他成员可能读到转述。'
function fieldDialog(state,field,save){
  const replacing=Boolean(field.check)
  const {source,value,at}=field.check||field
  const fromFile=field.method==='goal_signal'
  panel.innerHTML=`<div class="ptop"><h2>${replacing?'核对新依据':'跟踪这个字段'}</h2>${btn('close','关闭','X')}</div>
    <div class="settingsbody goal-editor memory-editor">
      <h3>${esc(field.subject)}</h3>
      ${replacing?`<p>此前记录 · ${esc(field.value)}</p>`:''}
      <div class="shelf-box">
        <b class="memory-value">${esc(value)}</b>
        <small>${esc(field.channel||(fromFile?'指定文件':'原始输入'))} · #${source} · ${fmt(at,true)}</small>
      </div>
      ${replacing?`<p>确认会取代旧记录，沿用 ${field.days} 天的有效期。</p>`:`<label>事实有效期<select id="memoryDays">${memoryDays()}</select></label>`}
      <p class="goal-info">${field.channel?'仅核对当前渠道中的同名字段。来源或字段变化后将暂停使用。':fromFile?'按长期目标的原定间隔核对文件。同名字段变更、消失或无法读取时暂停使用。':'后续对话中，单独一行写同名字段和冒号即可更新线索。出现不同值时暂停使用。'}有效期按原文时间起算，重复读取不会续期。</p>
      <p class="goal-info">${state.managed?'':managementNotice}保存后保留目标和有效记忆，旧对话、附件和成员经验仅留档。可回对话重新选择附件。</p>
      <div class="shelf-warning" id="fieldExpiry" hidden>该原文已超过所选期限。保存后仍需重新核验。</div>
      <div role="alert" class="memory-error"></div>
      <div class="row"><button data-act="close" class="soft">取消</button><button class="primary" id="memorySave">${replacing?'确认采用':'确认跟踪'}</button></div>
    </div>`
  const button=$('#memorySave'),error=$('.memory-error')
  const expiry=()=>{$('#fieldExpiry').hidden=at+(replacing?field.days:Number($('#memoryDays').value))*86400000>Date.now()}
  if(!replacing)$('#memoryDays').onchange=expiry
  expiry()
  button.onclick=async()=>{
    const change=replacing?{action:'replace',key:field.key,source,value}:
      {action:'track',subject:field.subject,value,source,days:Number($('#memoryDays').value)}
    button.disabled=true
    try{await save(change,state.revision,button)}
    catch(e){error.textContent=e.message;button.disabled=false}
  }
  panel.showModal()
}
function memoryDialog(state,action,entry,suggestion,save){
  const adding=action==='add'
  const title={add:'确认记忆',verify:'重新核验',stop:'停用记忆',resolve:'选用这条记忆'}[action]
  const label={add:state.managed?'确认保存':'确认并开启管理',verify:'确认核验',stop:'确认停用',resolve:'确认选用'}[action]
  const info={
    add:(state.managed?'':'首次保存会开启记忆管理。')+'变更后保留长期目标、有效记忆和新一轮起的历史。旧对话和成员经验仅留档，旧裁决如需保留请另存为规则。只有所选主服务直接收到记忆，其他成员可能读到转述。记忆不能授予工具权限。',
    verify:`请用新依据确认内容仍然属实。核验后有效期重新计算 ${entry?.days} 天。`,
    stop:'停用将取消正在运行或排队的分析。已发送的内容无法收回。后续分析仅保留长期目标、有效记忆与新一轮起的历史，旧记录仍可查。',
    resolve:'同主题的其他冲突记录将被取代。选用不会续期，过期后需另行核验。'
  }
  panel.innerHTML=`<div class="ptop"><h2>${title}</h2>${btn('close','关闭','X')}</div>
    <div class="settingsbody goal-editor memory-editor">
    ${adding?`
      <label>主题<input id="memorySubject" maxlength="60" placeholder="例如，A17 当前接收人" autofocus></label>
      <label>${suggestion?'原文摘录 · 可删减为一段连续原文':'内容'}<textarea id="memoryValue" maxlength="800" placeholder="只记录一条可以独立核对的内容">${esc(suggestion?.quote)}</textarea></label>
      <div class="goal-fields">
        <label>类型<select id="memoryKind"><option value="fact">事实</option><option value="rule" ${suggestion?.kind==='goal_signal'?'disabled':''}>规则</option></select></label>
        <label>有效期<select id="memoryDays">${memoryDays()}</select></label>
      </div>
      <p class="shelf-warning" id="memoryConflict" hidden>同一主题已有不同内容。保存后会暂停使用冲突记录，直到你选定一条。</p>`:`
      <h3>${esc(entry.subject)}</h3><div class="memory-value">${esc(entry.value)}</div>
      ${action==='resolve'?state.entries.filter(x=>x.key!==entry.key&&memorySubjectKey(x.subject)===memorySubjectKey(entry.subject)&&x.status==='conflict').map(x=>`<p>将被取代 · ${esc(x.value)}</p>`).join(''):''}
      <label>${action==='stop'?'停用原因':'新的核验依据'}<textarea id="memoryReason" maxlength="500" autofocus></textarea></label>`}
      <p class="goal-info">${info[action]}${['resolve','verify'].includes(action)?' 后续分析将从下一轮重新积累对话和成员经验。':''}${suggestion?' 摘录事实从原文记录时间起算，可能已过期。':''}</p>
      <div role="alert" class="memory-error"></div>
      <div class="row"><button class="soft" data-act="close">取消</button><button class="primary" id="memorySave">${label}</button></div>
    </div>`
  const button=$('#memorySave'),error=$('.memory-error')
  function change(){
    if(!adding)return {action,key:entry.key,reason:$('#memoryReason').value.trim()}
    const kind=$('#memoryKind').value
    return {action,subject:$('#memorySubject').value.trim(),value:$('#memoryValue').value.trim(),
      kind,days:kind==='rule'?0:Number($('#memoryDays').value),source:suggestion?.source??null}
  }
  if(adding){
    const days=$('#memoryDays'),options=days.innerHTML
    $('#memoryKind').onchange=e=>{
      days.disabled=e.target.value==='rule'
      days.innerHTML=days.disabled?'<option>长期有效</option>':options
    }
    $('.memory-editor').oninput=()=>{
      const c=change()
      $('#memoryConflict').hidden=!c.value||!state.entries.some(x=>memorySubjectKey(x.subject)===memorySubjectKey(c.subject)&&x.value!==c.value&&!['stopped','replaced'].includes(x.status))
    }
  }
  button.onclick=async()=>{
    const c=change()
    if(adding&&[...c.value].length>800)return error.textContent='请将摘录缩短到 800 字以内。'
    if(adding&&(!c.subject||!c.value))return error.textContent='请填写主题和内容。'
    if(suggestion&&!suggestion.quote.includes(c.value))return error.textContent='请保留一段连续原文。要改写内容，请单独新增记忆。'
    if(!adding&&!c.reason)return error.textContent=action==='stop'?'请填写停用原因。':'请填写新的核验依据。'
    button.disabled=true
    try{await save(c,state.revision,button)}
    catch(e){error.textContent=e.message;button.disabled=false}
  }
  panel.showModal()
}
async function memoryPage(requested,nav,sources){
  document.title='记忆与依据 · MixWork'
  const available=()=>items.filter(i=>i.channel!=='skill_demo')
  const id=requested||available().find(i=>i.state!=='draft'&&!i.archived)?.id||available()[0]?.id
  if(!id){
    page.innerHTML=top('记忆与依据')+empty('还没有事项','<a href="#home">先发起一次对话</a>')
    return
  }
  if(!requested)history.replaceState(null,'','#memory/'+id)
  page.innerHTML=top('记忆与依据',`<a class="soft" href="#item/${esc(id)}">${icon('MessageCircle',16)}打开事项</a>`)+
    `<div class="scroll"><section id="memory" aria-label="事项记忆">
      <div class="shelf-head">${icon('BookOpen',20)}<select id="memoryItem" aria-label="选择记忆事项"></select>
        <label class="shelf-search">${icon('Search',16)}<input type="search" id="memorySearch" aria-label="筛选当前列表" placeholder="筛选当前列表"></label>
      </div>
      <div id="memoryContent" class="shelf-content"><p class="loading">正在打开记忆…</p></div>
    </section></div>`
  const picker=$('#memoryItem'),content=$('#memoryContent'),search=$('#memorySearch')
  const alive=()=>nav===navVersion&&content.isConnected
  let state,key,section=sources?'suggestions':undefined,saving=false,sequence=0
  const current=()=>state.entries.find(x=>x.key===key)
  const matches=text=>text.toLowerCase().includes(search.value.trim().toLowerCase())
  function list(){
    const rows=state.entries.filter(x=>matches([x.subject,x.value,x.check?.value,memoryLabel(x),x.reason,memoryKind[x.kind]].join(' ')))
    if(!rows.length)return search.value?empty('没有匹配的记录'):empty('本事项还没有记忆','从待确认内容中选一条，或添加自己核实过的信息。')
    const groups=[['需要处理',['conflict','stale']],['正在使用',['active']],['留档',['stopped','replaced']]]
    if(!rows.some(x=>x.key===key))key=rows.find(x=>groups[0][1].includes(x.status))?.key??rows.find(x=>memoryLabel(x)==='临近复核')?.key??rows[0].key
    const files=groups.map(([label,statuses])=>{
      const entries=rows.filter(x=>statuses.includes(x.status))
      if(!entries.length)return ''
      return `<h3 class="shelf-group">${label} · ${entries.length}</h3>`+entries.map(x=>`
        <button class="shelf-file" data-memory-key="${x.key}" aria-pressed="${x.key===key}">
          ${icon(x.kind==='fact'?'CircleCheck':'Scale',19)}
          <span class="shelf-name"><b>${esc(x.subject)}</b><small>${esc(x.check?.value?x.value+' → '+x.check.value:x.value)}</small></span>
          <span class="memory-mark ${memoryLabel(x)==='临近复核'?'stale':x.status}">${memoryLabel(x)}</span>
        </button>`).join('')
    }).join('')
    return `<section class="shelf-columns"><div class="shelf-list">${files}</div>
      <aside class="shelf-pane">${memoryDetails(current(),state)}</aside></section>`
  }
  function render(){
    if(!state)return
    const tabs=[['entries','记忆',state.entries.length],['suggestions','待确认',state.candidates.length||state.suggestions.length],['history','变更记录']]
    let body
    if(section==='history'){
      body='<div class="shelf-log">'+(state.history.filter(e=>matches(e.title+' '+e.detail)).map(e=>
        `<a href="#item/${esc(id)}/event/${e.seq}"><small>${fmt(e.at,true)} · #${e.seq}</small><b>${esc(e.title)}</b><span class="memory-value">${esc(e.detail)}</span></a>`
      ).join('')||empty(search.value?'没有匹配的记录':'暂无变更记录'))+'</div>'
    }else if(section==='suggestions'){
      const fields=state.candidates.filter(x=>matches(x.subject+' '+x.value))
      const quotes=state.suggestions.filter(x=>matches(x.quote))
      const disabled=state.busy||state.archived?'disabled':''
      const excerpts=quotes.map(x=>`<article class="memory-quote">
          <div class="shelf-row split"><small>${memoryMethod[x.kind]} · ${fmt(x.at,true)}</small>${memorySource(id,x.source)}</div>
          <div class="shelf-row"><span class="memory-value">${esc(x.quote)}</span><button class="soft" data-memory-source="${state.suggestions.indexOf(x)+1}" ${disabled}>摘录</button></div>
        </article>`).join('')
      body=fields.length?`<p class="shelf-backfill">以下内容来自原文。点“跟踪”并确认后，发现变化时会在这里提醒你。</p>
        ${fields.map(x=>`<article class="memory-field">
          <div><b>${esc(x.subject)}</b><div class="memory-value">${esc(x.value)}</div>
          <small>${esc(x.channel||memoryMethod[x.method])} · ${fmt(x.at)}　${memorySource(id,x.source)}</small></div>
          <button class="soft" data-track="${state.candidates.indexOf(x)}" ${disabled}>跟踪</button>
        </article>`).join('')}
        ${quotes.length?`<details class="memory-raw"><summary>自行摘录原文 · ${quotes.length}</summary>${excerpts}</details>`:''}`:
        excerpts?'<p class="shelf-backfill">选取原文中值得保留的内容，确认后才会在这件事中使用。</p>'+excerpts:empty(search.value?'没有匹配的原文':'暂无候选原文')
    }else body=list()
    content.innerHTML=`<nav aria-label="记忆管理">${tabs.map(([action,name,count])=>`
      <button data-memory="${action}" aria-pressed="${action===section}">${name}${count?' '+count:''}</button>`).join('')}
      <button class="shelf-linkbtn" data-memory="add" ${state.busy||state.archived?'disabled':''}>${icon('Plus',15)}新增记忆</button></nav>
      ${state.archived?'<p class="shelf-backfill">事项已归档，恢复事项后可继续管理记忆。</p>':state.busy?'<p class="shelf-backfill">事项运行中，当前只可停用记忆。</p>':''}
      ${body}<footer><span>${state.managed?'已开启记忆管理':'未确认的信息不会作为记忆使用'}</span><span>仅用于这件事，使用不会延长有效期</span></footer>`
  }
  function sync(data){
    state=data
    section??=state.entries.length||!(state.suggestions.length+state.candidates.length)?'entries':'suggestions'
    render()
    // Time alone can invalidate a fact without producing a workspace change.
    scheduleMemory(state.next,refreshMemory)
  }
  refreshMemory=async()=>{
    picker.innerHTML=available().map(i=>`<option value="${esc(i.id)}" ${i.id===id?'selected':''}>${i.archived?'[已归档] ':''}${esc(i.title)}</option>`).join('')
    picker.value=id
    const n=++sequence
    try{
      const data=await request('memory',{id})
      if(alive()&&n===sequence&&!saving)sync(data)
    }catch(e){
      if(alive()&&n===sequence)content.innerHTML=empty('无法读取记忆',esc(e.message)+'<button class="soft" data-memory="retry">重试</button>')
    }
  }
  async function save(change,revision,button){
    saving=true
    try{
      const data=await request('memory_change',{id,revision,change})
      if(!alive())return
      if(button.isConnected)panel.close()
      sequence++
      section='entries';search.value=''
      key=['track','add','replace'].includes(change.action)?data.revision:change.key
      history.replaceState(null,'','#memory/'+id)
      sync(data)
    }catch(e){
      if(alive()){
        saving=false
        await refreshMemory()
      }
      throw e
    }finally{saving=false}
  }
  search.oninput=render
  picker.onchange=()=>location.hash='memory/'+picker.value
  content.onclick=e=>{
    const b=e.target.closest('button')
    if(!b||saving)return
    const {memory:action,memoryKey,memorySource}=b.dataset
    if(action==='retry')return refreshMemory()
    if(b.hasAttribute('data-track')){
      fieldDialog(state,state.candidates[Number(b.dataset.track)],save)
    }else if(action==='replace'){
      fieldDialog(state,current(),save)
    }else if(memoryKey){
      key=Number(memoryKey);render()
      if(content.clientWidth<700)content.querySelector('.shelf-pane').scrollIntoView({block:'start'})
    }else if(['entries','suggestions','history'].includes(action)){
      section=action;search.value='';render()
      history.replaceState(null,'','#memory/'+id+(action==='suggestions'?'/sources':''))
    }else if(memorySource){
      memoryDialog(state,'add',null,state.suggestions[Number(memorySource)-1],save)
    }else memoryDialog(state,action,current(),null,save)
  }
  await refreshMemory()
}

function historyPage(){
  const log=view==='log',title=log?'操作记录':'归档事项'
  document.title=title+' · MixWork'
  const actions=log?`<button class="soft" data-act="verify">${icon('ShieldCheck',16)}校验记录</button><button class="soft" data-act="exportall">${icon('Download',16)}导出</button>`:''
  page.innerHTML=top(title,actions)+`<div class="scroll"><div class="history">
    <div class="filters"><label class="search">${icon('Search',16)}<input type="search" id="historySearch" placeholder="搜索${title}" aria-label="搜索${title}"></label>
    ${log?'':`<select id="archiveFilter" aria-label="筛选归档状态"><option value="">全部状态</option>${Object.entries(status).map(([k,v])=>`<option value="${k}">${v}</option>`).join('')}</select>`}</div>
    <div id="list"></div></div></div>`
  if(log)$('#historySearch').value=historySearch
  renderHistory()
}
async function logs(before=''){
  const seq=++lastLog
  try{
    const rows=await request('log?before='+before+'&q='+encodeURIComponent(historySearch))
    if(seq!==lastLog||view!=='log')return
    const out=rows.map(e=>`<a class="logrow" data-item="${e.item}" href="${recordHref(e)}">
      <span class="logtime">${fmt(e.at,true)}</span><span class="actor">${esc(selectedName(e.actor))}</span>
      <span class="logname"><b>${esc(e.title)}</b><small>${esc(e.itemTitle)}</small></span>
      <code>#${e.seq}</code>${icon('ChevronRight',16)}</a>`).join('')
    if(before){$('#more')?.remove();$('#list').insertAdjacentHTML('beforeend',out)}
    else $('#list').innerHTML=out||empty('没有匹配的记录','输入关键词或调整搜索条件')
    if(rows.length===80)$('#list').insertAdjacentHTML('beforeend',`<button id="more" class="soft" data-more="${rows.at(-1).seq}">查看更多</button>`)
  }catch(e){tip(e.message)}
}
function renderHistory(){
  if(view==='log')return logs()
  const rows=items.filter(i=>i.archived&&(!archiveFilter||i.state===archiveFilter)&&match(i,historySearch))
  $('#list').innerHTML=rows.map(i=>`<a class="task" data-item="${i.id}" href="#item/${i.id}">
    ${icon(glyph[i.icon]||'MessageCircle',20)}
    <span class="logname"><b>${esc(i.title)}</b><small>${esc(i.error||i.summary)}</small></span>
    ${pill(i)}<time>${fmt(i.updated)}</time>${icon('ChevronRight',17)}</a>`).join('')||
    (historySearch||archiveFilter?empty('未找到匹配的事项','可以试试其他关键词或状态'):empty('暂无归档事项','归档的对话可在这里恢复。'))
}
async function navigate(){
  reading=null
  const version=++navVersion
  const route=location.hash.slice(1),match=route.match(/^item\/([\w-]+)(?:\/event\/(\d+)|(\/channels))?$/)
  const watchMatch=desktop&&route.match(/^watch(?:\/event\/(\d+))?$/)
  const shelfMatch=desktop&&route.match(/^artifacts(?:\/([\w-]+))?$/)
  const abilitiesMatch=desktop&&route.match(/^abilities(?:\/([\w-]+))?$/)
  const memoryMatch=desktop&&route.match(/^memory(?:\/([\w-]+)(\/sources)?)?$/)
  const backToMetrics=watchMatch&&!watchMatch[1]&&metricOrigin
  metricOpen=backToMetrics?.key||''
  metricReport=null
  if(metricOrigin?.hash!==location.hash)metricOrigin=null
  watchSnapshot=null;highlight=null;watchLimit=30;refreshShelf=null;refreshMemory=null;refreshAbilities=null
  clearTimeout(memoryTimer)
  if(!abilitiesMatch)abilityFilter=null
  view=abilitiesMatch?'abilities':memoryMatch?'memory':shelfMatch?'artifacts':watchMatch?'watch':match?'item':['log','archive'].includes(route)?route:'home'
  selected=match?.[1]||null
  detail=null;tab='trace';archiveFilter='';historySearch=view==='log'?logQuery||'':'';logQuery=null
  if(panel.open)panel.close()
  page.replaceChildren();aside.replaceChildren()
  sidebar();dismiss()
  if(abilitiesMatch){
    await abilitiesPage(abilitiesMatch[1],version)
  }else if(memoryMatch){
    await memoryPage(memoryMatch[1],version,memoryMatch[2])
  }else if(shelfMatch){
    await artifactShelf(shelfMatch[1],version)
  }else if(watchMatch){
    page.innerHTML=top('运行检查')
    await watchPage(Number(watchMatch[1])||null)
    if(backToMetrics&&version===navVersion){
      const target=$(`.measure-list [data-key="${metricOpen}"]`)
      target?.scrollIntoView({block:'center'})
      target?.focus({preventScroll:true})
    }
  }else if(selected){
    page.innerHTML=top('对话')+'<p class="loading">正在打开…</p>'
    try{
      await loadThread(selected,version,match[2])
      if(desktop&&match[3]&&version===navVersion&&detail?.goal){
        history.replaceState(null,'','#item/'+selected)
        await goalChannels()
      }
    }
    catch(e){
      if(version!==navVersion)return
      page.innerHTML=top('对话')+empty(esc(e.message),'<a href="#home">回到新对话</a>')
      renderInfo()
    }
  }else if(view==='home'){
    home();renderInfo();updateActivity(version)
  }else historyPage()
  layout()
}
async function updateActivity(version){
  const snapshot=revision
  try{
    const events=await request('log')
    if(version!==navVersion||revision!==snapshot||view!=='home')return
    activity=events
    if(tab==='trace')renderInfo()
  }catch{if(version===navVersion)online=false;connection()}
}

let pollInFlight=false,refreshId=0
async function refresh(force=false){
  if(pollInFlight&&!force)return
  const id=++refreshId
  pollInFlight=true
  try{
    const data=await request('overview')
    if(id!==refreshId)return
    const changed=force||!online||data.revision!==revision
    if(!online){online=true;connection()}
    if(!changed)return
    items=data.items;revision=data.revision
    updateMonitor(data.watch)
    renderThreads()
    if(selected){
      const prev=detail
      await loadThread(selected,navVersion)
      if(detail===prev)renderInfo()
      if(panel.open&&$('#goalChannels'))await refreshChannels?.()
    }else if(view==='home'){
      if(tab!=='trace')renderInfo()
      await updateActivity(navVersion)
    }else if(view==='watch')await watchPage(highlight)
    else if(view==='artifacts')await refreshShelf?.()
    else if(view==='memory')await refreshMemory?.()
    else if(view==='abilities')await refreshAbilities?.()
    else renderHistory()
  }catch{
    if(id===refreshId&&online){online=false;connection()}
  }finally{if(id===refreshId)pollInFlight=false}
}
function clearFilters(){
  query=filter=''
  $('#lookup').value=$('#filter').value=''
  renderThreads()
}
document.addEventListener('click',async e=>{
  const link=e.target.closest('a[href^="#"]')
  if(link?.closest('.measure-examples')&&!e.metaKey&&!e.ctrlKey&&!e.shiftKey&&!e.altKey){
    metricOrigin={hash:link.hash,seq:Number(link.hash.split('/').at(-1)),key:metricOpen}
  }
  if(link?.dataset.reader&&desktop&&!e.metaKey&&!e.ctrlKey&&!e.shiftKey&&!e.altKey){
    e.preventDefault()
    return readEvidence(link,Number(link.dataset.reader),JSON.parse(link.dataset.lines))
  }
  if(link&&link.hash===location.hash){
    dismiss()
    if(link.hasAttribute('data-choose'))$('.choices textarea')?.focus()
    else $('.composer textarea')?.focus()
  }
  const b=e.target.closest('button')
  if(!b)return
  try{
    const d=b.dataset
    if(desktop&&d.folder){
      b.disabled=true
      try{await request('storage_open',{folder:d.folder,id:d.folder==='goal'?selected:null})}
      catch(e){
        const error=b.closest('.storage-body')?.querySelector('.storage-error')
        if(error)error.textContent=e.message
        else tip(e.message)
      }finally{b.disabled=false}
      return
    }
    if(d.act==='search-all'){
      if(view!=='log'){logQuery=query;location.hash='log'}
      else{historySearch=query;$('#historySearch').value=query;dismiss();renderHistory()}
      return
    }
    if(d.act==='reuse-last')return filesUI.reuse(recentFiles())
    if(d.openFile!=null||d.removeFile!=null)return filesUI.handleButton(b,detail)
    if(reading&&(d.tab||d.act==='dismiss'))return leaveReader()
    if(desktop&&d.act?.startsWith('goal-'))return await goalAction(b)
    if(desktop&&(d.act?.startsWith("watch")||d.act==="resolve"))return await watchAction(b)
    if(d.more)return logs(d.more)
    if(d.tab)return aside.inert?openInfo(tab):hideInfo()
    if(d.info){
      tab=d.info;renderInfo();$('.feed').scrollTop=0
      return
    }
    if(d.filePrompt!=null){
      const prev=$('.composer textarea').value,task=filePrompts[d.filePrompt][2]
      fillDraft(filePrompts.some(p=>p[2]===prev)||!prev?task:task+'\n\n'+prev)
      return
    }
    if(d.prompt!=null){
      const prev=$('.composer textarea').value
      fillDraft(prompts[d.prompt][2]+prev)
      return
    }
    if(d.opt!=null){
      const input=b.form.elements.input
      input.value=detail.item.options[d.opt]
      input.dispatchEvent(new Event('input',{bubbles:true}))
      return
    }
    switch(d.act){
      case 'skill-info':openInfo('info');$('.feed').scrollTop=0;break
      case 'skill-stop':stopSkill(d);break
      case 'team':{
        const scope=b.form.dataset.scope
        if(collaboration.has(scope))collaboration.delete(scope)
        else collaboration.add(scope)
        updateTeamButton()
        b.form.elements.input.focus()
        break
      }
      case 'library':toggleLibrary();break
      case 'search':toggleLibrary(true);break
      case 'dismiss':dismiss();break
      case 'clearfilter':filter=$('#filter').value='';renderThreads();break
      case 'settings':dismiss();settings();break
      case 'providers-refresh':{
        b.disabled=true
        try{
          const next=await request('providers')
          if(b.isConnected&&panel.open){
            const lost=applyProviderModels(next)
            if(!desktop)settings()
            if(!lost)tip(next.some(p=>p.id==='providers-file')?'配置文件有误，请查看服务列表':'服务列表已刷新')
          }
        }finally{b.disabled=false}
        break
      }
      case 'provider-manage':if(desktop)await manageProviders();break
      case 'close':panel.close();break
      case 'latest':$('#conversation').scrollTop=$('#conversation').scrollHeight;break
      case 'copy-reply':{
        const text=b.closest('.reply').querySelector('.prose').textContent
        try{
          if(!navigator.clipboard)throw Error()
          await navigator.clipboard.writeText(text)
          tip('已复制答复')
        }catch{
          const r=document.createRange()
          r.selectNodeContents(b.closest('.reply').querySelector('.prose'))
          const sel=getSelection();sel.removeAllRanges();sel.addRange(r)
          if(document.execCommand('copy')){sel.removeAllRanges();tip('已复制答复')}
          else tip('已选中答复，请使用系统复制')
        }
        break
      }
      case 'file':b.form.querySelector('[type=file]').click();break
      case 'retry':{
        const run=detail.runs.at(-1),event=detail.events.findLast(e=>e.run===run.id&&e.kind==='input')
        const current=$('.composer textarea').value
        if(current||filesUI.entries(selected).length||pending.has(selected))return tip('当前有未发送的内容，请先处理草稿再取回。')
        const input=event?filesUI.restore(event.detail,selected):run.input
        if(input)fillDraft(input)
        break
      }
      case 'export':case 'exportall':await downloadRecords(d.act==='exportall');break
      case 'showlog':panel.close();location.hash='log';break
      case 'verify':{
        const v=await request('verify')
        tip(v.ok?'校验通过，'+v.count+' 条记录的摘要链完整':'校验未通过，异常记录 #'+v.broken);break
      }
      case 'archive':case 'restore':case 'cancel':{
        const id=selected
        b.disabled=true
        try{await request('items/'+id+'/'+d.act,{})}finally{b.disabled=false}
        if(id===selected&&d.act==='archive')location.hash='home'
        tip({archive:'已归档，可在归档页恢复',restore:'事项已恢复到工作台',cancel:'已停止分析'}[d.act])
        await refresh(true);break
      }
    }
  }catch(err){tip(err.message)}
})
document.addEventListener('input',e=>{
  const t=e.target
  if(t.id==='lookup'){query=t.value;renderThreads()}
  if(t.id==='historySearch'){historySearch=t.value;renderHistory()}
  if(t.matches('textarea')&&t.form){
    drafts.set(t.form.dataset.scope,t.value)
    if(t.matches('.composer textarea'))resizeInput(t)
    else t.form.querySelectorAll('[data-opt]').forEach(b=>b.setAttribute('aria-pressed',String(t.value===b.textContent)))
  }
})
document.addEventListener('change',async e=>{
  const t=e.target
  if(t.id==='teamReviewer')$('.review-scope').textContent=reviewScope(t.value)
  if(t.matches('[data-model]'))setModel(t.value)
  if(t.id==='filter'){filter=t.value;renderThreads()}
  if(t.id==='archiveFilter'){archiveFilter=t.value;renderHistory()}
  if(t.type==='file'&&t.files.length&&t.form?.classList.contains('chat-input')){
    const files=[...t.files]
    t.value=''
    filesUI.add(t.form,files)
  }
})
document.addEventListener('keydown',e=>{
  if(e.isComposing||e.keyCode===229||panel.open)return
  // Let the browser dismiss the active picker without closing the sidebar.
  if(e.key==='Escape'&&windows&&CSS.supports('selector(select:open)')&&$('select:open'))return
  if(e.key==='Escape')return reading?leaveReader():dismiss()
  if((e.metaKey||e.ctrlKey)&&e.key.toLowerCase()==='k'){e.preventDefault();toggleLibrary(true)}
  if(e.key!=='Enter'||e.shiftKey||!e.target.matches('textarea'))return
  if(e.target.matches('.choices textarea')&&!e.metaKey&&!e.ctrlKey)return
  e.preventDefault()
  const form=e.target.form
  if(!e.repeat&&!form.querySelector('.primary').disabled)form.requestSubmit()
})
document.addEventListener('submit',async e=>{
  e.preventDefault()
  const form=e.target,{scope,form:key}=form.dataset
  if(!scope||!form.elements.input)return
  const chat=key==='home'||key==='reply'
  if(chat&&filesUI.update(form))return
  const attachments=chat?filesUI.entries(scope).map(({name,text})=>({name,text})):[]
  const draft=form.elements.input.value.trim()
  const input=draft||(attachments.length?filesUI.defaultMessage:'')
  if(desktop&&attachments.length&&input.startsWith('/整理'))return tip('整理指令只处理已有成果，请先移除附件或改用普通提问')
  if(!input||pending.has(scope)||busy(detail?.item))return
  if(desktop&&input.startsWith('/整理')&&key!=='decision')return shelfCommand(scope,input)
  if(chat&&!models.some(m=>m.id===provider&&availableModel(m))){
    settings()
    return
  }
  const version=navVersion
  pending.add(scope)
  form.querySelector('.primary').disabled=true
  try{
    if(key==='goalNote'){
      await request('goal_note',{id:scope,version:detail.goal.version,note:input})
      if(drafts.get(scope)?.trim()===input){drafts.delete(scope);form.elements.input.value=''}
      tip('已补充材料，目标将重新评估')
    }else if(key==='decision'){
      await request('items/'+selected+'/decide',{answer:input})
      drafts.delete(scope);tip('已记录你的决定')
    }else{
      const item=key==='reply'?scope:null
      const collaborate=!!desktop&&canCollaborate()&&collaboration.has(scope)
      const reviewer=collaborate&&$('#teamReviewer')?.value||undefined
      const identity=JSON.stringify([item,input,provider,collaborate,reviewer,attachments])
      if(retries.get(scope)?.identity!==identity)retries.set(scope,{identity,nonce:crypto.randomUUID?.()||crypto.getRandomValues(new Uint32Array(4)).join('-')})
      const result=await request('submit',{item,input,provider,...(attachments.length?{attachments}:{}),...(collaborate?{collaborate,reviewer}:{}),nonce:retries.get(scope).nonce})
      retries.delete(scope)
      collaboration.delete(scope);updateTeamButton()
      if(attachments.length)filesUI.clear(scope)
      if((drafts.get(scope)||'').trim()===draft){
        drafts.delete(scope)
        const live=$('.composer')
        if(live?.dataset.scope===scope)live.elements.input.value=''
      }
      if(version===navVersion){
        if(!item){clearFilters();location.hash='item/'+result.id}
        else $('#conversation').scrollTop=$('#conversation').scrollHeight
      }
    }
    await refresh(true)
  }catch(err){tip(err.message)}finally{
    pending.delete(scope)
    const current=page.querySelector('form')
    if(current?.dataset.scope===scope){
      if(key==='decision')current.querySelector('.primary').disabled=false
      else resizeInput(current.elements.input)
    }
  }
})
let refreshTimer
function onDesktopChange(){
  clearTimeout(refreshTimer)
  refreshTimer=setTimeout(()=>{if(!document.hidden)refresh(true)},60)
}
async function init(){
  let unlisten
  try{
    if(desktop){
      workspaceLocation=await desktop.core.invoke('location_status')
      if(workspaceLocation&&!workspaceLocation.active)return firstWorkspace(workspaceLocation)
      unlisten=await desktop.event.listen('mixwork-changed',onDesktopChange)
    }
    const [providers,data]=await Promise.all([request('providers'),request('overview')])
    models=providers.filter(p=>p.id!=='preview');items=data.items;revision=data.revision;monitor=data.watch
    if(!models.some(p=>availableModel(p)&&p.id===provider)){
      provider=provider===null?(models.find(p=>availableModel(p)&&!p.managed&&!p.fromFile)?.id||''):''
      if(!provider)localStorage.setItem('mixwork-model','')
    }
  }catch(err){
    unlisten?.()
    if(desktop){
      if(workspaceLocation?.active){
        try{
          workspaceLocation=await desktop.core.invoke('location_recover')
          if(workspaceLocation)return firstWorkspace({...workspaceLocation,error:err.message||String(err)})
        }catch{}
      }
      page.innerHTML=empty('暂时无法打开桌面工作台',esc(err.message||err))
      return
    }
    page.innerHTML='<div class="empty">无法连接本地服务，请检查 MixWork 是否已启动。</div>'
    setTimeout(init,3000);return
  }
  window.addEventListener('hashchange',navigate)
  for(const media of [wide,compact])media.addEventListener('change',dismiss)
  window.addEventListener('resize',()=>resizeInput($('.composer textarea')))
  document.addEventListener('visibilitychange',()=>{if(!document.hidden)refresh()})
  await navigate()
  if(desktop){
    desktop.core.invoke('ready',{painted:false})
    requestAnimationFrame(()=>requestAnimationFrame(()=>desktop.core.invoke('ready',{painted:true})))
  }else setInterval(()=>{if(!document.hidden)refresh()},1600)
}
init()
