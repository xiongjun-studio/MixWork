import {accept,extract,isImage} from './resources.js'

const defaultMessage='请概括附件内容，列出重点和待办。'
const limit=20000
const MAX_FILES=8
const heading=name=>'\n\n【参考文件：'+name+'】\n'
const extension=name=>name.split('.').at(-1).toUpperCase().slice(0,5)
const sizeOf=files=>files.reduce((n,f)=>n+heading(f.name).length+(f.text?.length||0),0)

// Event ranges are measured in UTF-16 offsets by both backends. Reopen
// snapshots, never paths. Legacy messages stay readable without parsing markers.
export function snapshot(data){
  const meta=data.attachments
  if(!Array.isArray(meta?.files)||typeof data.text!=='string')return {message:data.text,files:[]}
  return {message:data.text.slice(0,meta.messageEnd),
    files:meta.files.map(f=>({name:f.name,text:data.text.slice(f.start,f.end)}))}
}

export function attachmentUI({page,panel,icon,esc,tip,resizeInput,pending}){
  const drafts=new Map()
  const entries=scope=>drafts.get(scope)||[]
  const current=()=>page.querySelector('.composer.chat-input')
  const description='文档、表格、PDF、代码'+(window.__TAURI__?'、图片文字':'')
  const getInput=form=>form.elements.input.value.trim()
  let queue=Promise.resolve()
  function card(file,index,seq){
    const editing=seq==null
    const name=esc(file.name)
    const hint=file.error||(!file.text?'正在读取…':[file.note,file.text.length.toLocaleString('zh-CN')+' 字'].filter(Boolean).join(' · '))
    const ext=extension(file.name)
    return `<div class="file-chip ${file.error?'problem':''}">
      <button type="button" data-open-file="${index}" ${editing?'':'data-seq="'+seq+'"'} title="${name}" ${file.text?'':'disabled'}>
      <span class="file-type" data-ext="${esc(ext)}">${esc(ext)}</span>
      <span><b>${name}</b><small>${esc(hint)}</small></span></button>
      ${editing?`<button type="button" class="iconbtn" data-remove-file="${index}" aria-label="移除 ${name}">${icon('X',15)}</button>`:''}
    </div>`
  }
  function markup(scope){
    const files=entries(scope)
    return `<div class="file-tray" ${files.length?'':'hidden'}>${files.map((f,i)=>card(f,i)).join('')}</div>
      <div class="attachment-status" role="status" hidden></div>
      <input type="file" multiple hidden accept="${accept}">
      <button type="button" data-act="file" title="添加文件 · ${description}" aria-label="添加文件" class="attach iconbtn">${icon('Paperclip',18)}<span>添加文件</span></button>`
  }
  function sent(data,seq){
    const {files,message}=snapshot(data)
    return `<div class="prose">${esc(message)}</div>`+(files.length?
      `<div class="sent-files">${files.map((f,i)=>card(f,i,seq)).join('')}</div>`:'')
  }
  function update(form){
    const files=entries(form.dataset.scope)
    const status=form.querySelector('.attachment-status')
    status.hidden=!files.length
    if(!files.length)return !getInput(form)
    const failed=files.find(f=>f.error),reading=files.some(f=>!f.text)
    const over=(getInput(form)||defaultMessage).length+sizeOf(files)-limit
    const problem=failed?failed.error+'，请移除后再发送':reading?'正在本机提取文字…':over>0?'超出 '+over+' 字，点击文件可删减内容':''
    status.classList.toggle('warning',!!failed||over>0)
    status.textContent=problem||(!getInput(form)?'直接发送将概括重点和待办 · ':'')+'仅发送文件名和文字 · 点击可核对'
    return !!problem
  }
  function refresh(scope,showLast=false){
    const form=current()
    if(!form||form.dataset.scope!==scope)return
    const tray=form.querySelector('.file-tray')
    const files=entries(scope)
    tray.hidden=!files.length
    tray.innerHTML=files.map((f,i)=>card(f,i)).join('')
    resizeInput(form.elements.input)
    if(showLast)tray.scrollLeft=tray.scrollWidth
  }
  function add(form,files){
    const scope=form.dataset.scope
    if(pending.has(scope))return tip('正在发送，请稍候再添加文件')
    const list=entries(scope)
    if(!files.length)return
    if(files.length+list.length>MAX_FILES)return tip('每条消息最多添加 8 个文件，请分批选择')
    drafts.set(scope,list)
    for(const file of files){
      const entry={name:file.name}
      list.push(entry)
      queue=queue.then(async()=>{
        if(!entries(scope).includes(entry))return
        try{
          const data=await extract(file)
          if(!entries(scope).includes(entry))return
          if(list.some(x=>x!==entry&&x.name===entry.name&&x.text===data.text)){
            list.splice(list.indexOf(entry),1)
            if(current()?.dataset.scope===scope)tip('已忽略重复文件')
          }else Object.assign(entry,data)
        }catch(err){entry.error=err.message||'读取失败，请重新选择'}
        refresh(scope)
      }).catch(()=>{entry.error='读取失败，请移除后重试'})
    }
    refresh(scope,true)
    form.elements.input.focus({preventScroll:true})
  }
  function reuse(files){
    const form=current()
    if(!form||pending.has(form.dataset.scope))return
    const scope=form.dataset.scope,list=entries(scope)
    const extra=files.filter(f=>!list.some(x=>x.name===f.name&&x.text===f.text))
    if(!extra.length)return tip('本轮已添加这些附件')
    if(list.length+extra.length>MAX_FILES)return tip('本轮最多 8 个附件，请逐份选择')
    list.push(...extra.map(({name,text})=>({name,text,note:'来自历史消息'})))
    drafts.set(scope,list)
    if(panel.open)panel.close()
    refresh(scope,true)
    form.elements.input.focus({preventScroll:true})
  }
  function preview(file,scope){
    if(!file?.text||panel.open)return
    const editing=scope!=null
    const allowReuse=!editing&&current()&&!pending.has(current().dataset.scope)
    const label=editing?'发送前可删减文字，修改只影响本次附件。':'本轮发送的文字快照'
    const note=isImage(file.name)?'图片文字由本机识别，可能有误。':''
    panel.innerHTML=`<div class="ptop"><h2 id="attachmentTitle">${esc(file.name)}</h2><button type="button" class="iconbtn" data-act="close" aria-label="关闭">${icon('X')}</button></div>
      <div class="file-reader"><p>${note+label}</p><textarea aria-label="附件文字" spellcheck="false" ${editing?'':'readonly'}></textarea>
      <footer><small role="status"></small>${editing?'<button class="soft" data-excerpt>只留选中部分</button><button class="primary" data-save-excerpt>完成</button>':allowReuse?'<button class="primary" data-reuse>添加到本轮</button>':'<button class="soft" data-act="close">关闭</button>'}</footer></div>`
    panel.setAttribute('aria-labelledby','attachmentTitle')
    panel.addEventListener('close',()=>panel.removeAttribute('aria-labelledby'),{once:true})
    const field=panel.querySelector('textarea'),counter=panel.querySelector('small')
    const save=panel.querySelector('[data-save-excerpt]')
    const count=()=>{
      const available=editing?limit-(getInput(current())||defaultMessage).length-sizeOf(entries(scope))+file.text.length:limit
      counter.textContent=field.value.length.toLocaleString('zh-CN')+' 字'+(editing&&field.value.length>available?' · 还需减少 '+(field.value.length-available)+' 字':'')
      if(save)save.disabled=!field.value.trim()
    }
    field.value=file.text
    count()
    if(editing){
      field.oninput=count
      panel.querySelector('[data-excerpt]').onclick=()=>{
        const pick=field.value.slice(field.selectionStart,field.selectionEnd)
        if(!pick.trim())return tip('请先选中需要发送的文字')
        field.value=pick;count();field.focus()
      }
      save.onclick=()=>{
        if(entries(scope).includes(file)&&file.text!==field.value){
          file.text=field.value;file.note='已编辑'
          refresh(scope)
        }
        panel.close()
        current()?.elements.input.focus({preventScroll:true})
      }
    }
    if(allowReuse)panel.querySelector('[data-reuse]').onclick=()=>reuse([file])
    panel.showModal()
  }
  function handleButton(button,detail){
    const {removeFile,openFile,seq}=button.dataset
    const scope=current()?.dataset.scope
    if(seq!==undefined){
      const data=detail?.events.find(e=>e.seq===Number(seq))?.detail
      if(data)preview(snapshot(data).files[openFile])
    }else if(!pending.has(scope)){
      if(removeFile!=null){
        entries(scope).splice(+removeFile,1)
        if(!entries(scope).length)drafts.delete(scope)
        refresh(scope)
        current()?.elements.input.focus({preventScroll:true})
      }else preview(entries(scope)[openFile],scope)
    }
  }
  const hasFiles=e=>Array.from(e.dataTransfer?.types||[]).includes('Files')
  const target=()=>!panel.open&&!page.inert&&current()
  const clearDrag=()=>page.classList.remove('dropping')
  document.addEventListener('dragover',e=>{
    if(!hasFiles(e))return
    e.preventDefault()
    const ok=target()&&page.contains(e.target)
    e.dataTransfer.dropEffect=ok?'copy':'none'
    page.classList.toggle('dropping',!!ok)
  })
  document.addEventListener('dragleave',e=>{if(!e.relatedTarget)clearDrag()})
  document.addEventListener('dragend',clearDrag)
  document.addEventListener('drop',e=>{
    clearDrag()
    if(!hasFiles(e))return
    e.preventDefault()
    const form=target()
    if(form&&page.contains(e.target))add(form,[...e.dataTransfer.files])
    else tip('请在普通对话里添加文件')
  })
  document.addEventListener('paste',e=>{
    const files=e.clipboardData?.files
    const form=target()
    if(!form||!files?.length||(!form.contains(e.target)&&e.target!==document.body))return
    if(e.clipboardData.getData('text/plain')&&[...files].every(f=>f.type.startsWith('image/')))return
    e.preventDefault()
    add(form,[...files])
  })
  function restore(data,scope){
    const {message,files}=snapshot(data)
    if(files.length){
      if(entries(scope).length)return tip('已有待发送附件，请先移除或发送后再重试')
      drafts.set(scope,files)
      refresh(scope)
    }
    return message
  }
  function stageAnswer(reply){
    drafts.set('home',[{name:'目标答复-'+reply.seq+'.md',text:reply.detail.body,note:'引用答复'}])
  }
  function clear(scope){
    drafts.delete(scope)
    refresh(scope)
  }
  return {hasDraft:()=>[...drafts.values()].some(files=>files.length),markup,sent,add,update,handleButton,clear,restore,defaultMessage,entries,reuse,stageAnswer}
}
