// Extraction is local. Only a file name and the reviewed text leave the composer.
const extensions='txt md markdown csv tsv log json jsonl ndjson xml yaml yml toml ini sql html htm css scss js mjs cjs ts tsx jsx vue py rb rs go java kt swift c cpp h hpp cs sh ps1 php r lua tex srt vtt'.split(' ')
const office=['docx','xlsx','pptx']
const images=['png','jpg','jpeg','webp']
const MAX=100000
const typeOf=name=>name.split('.').at(-1).toLowerCase()
export const isImage=name=>images.includes(typeOf(name))
export const accept=[...extensions,...office,'pdf',...(window.__TAURI__?images:[])].map(x=>'.'+x).join(',')
function check(value,msg){if(!value)throw new Error(msg)}

async function readText(file){
  check(file.size<=MAX*4,'文本过长，请先拆分文件')
  const bytes=new Uint8Array(await file.arrayBuffer())
  const encoding=bytes[0]===255&&bytes[1]===254?'utf-16le':bytes[0]===254&&bytes[1]===255?'utf-16be':'utf-8'
  let text
  try{text=new TextDecoder(encoding,{fatal:true}).decode(bytes)}
  catch{throw new Error('无法识别编码，请另存为 UTF-8 文本')}
  check(!/[\0-\x08\x0e-\x1f]/.test(text),'文件含二进制内容，请选择纯文本文件')
  return text
}

async function readPDF(file){
  const pdf=await import('./vendor/pdfjs/pdf.js')
  pdf.GlobalWorkerOptions.workerSrc=new URL('./vendor/pdfjs/worker.js',import.meta.url).href
  const task=pdf.getDocument({data:new Uint8Array(await file.arrayBuffer()),isEvalSupported:false,
    useWasm:false,disableFontFace:true,enableXfa:false,verbosity:0})
  const pages=[]
  let size=0,empty=0
  try{
    const doc=await task.promise
    check(doc.numPages<=80,'PDF 超过 80 页，请拆分后添加')
    for(let i=1;i<=doc.numPages;i++){
      const page=await doc.getPage(i)
      const {items}=await page.getTextContent()
      const text=items.map(x=>x.str+(x.hasEOL?'\n':'')).join('').trim()
      page.cleanup()
      if(!text){empty++;continue}
      size+=text.length
      check(size<=MAX,'PDF 文字过多，请拆分后添加')
      pages.push('第 '+i+' 页\n'+text)
    }
  }catch(err){
    if(err.name==='PasswordException')throw new Error('PDF 已加密，请先解锁')
    if(err.message?.startsWith('PDF '))throw err
    throw new Error('无法读取 PDF，请检查文件是否完整')
  }finally{await task.destroy()}
  check(pages.length,'PDF 没有文字层，请改用文字版或在桌面端粘贴截图')
  return {text:pages.join('\n\n'),note:empty?'有 '+empty+' 页未提取到文字':'PDF 文字'}
}

async function recognize(file){
  check(window.__TAURI__,'请使用桌面版识别图片文字')
  const bytes=new Uint8Array(await file.slice(0,12).arrayBuffer())
  const magic=String.fromCharCode(...bytes)
  check(magic.startsWith('\x89PNG\r\n\x1a\n')||magic.startsWith('\xff\xd8\xff')||
    (magic.startsWith('RIFF')&&magic.endsWith('WEBP')),'图片格式不受支持')
  const bitmap=await createImageBitmap(file).catch(()=>null)
  check(bitmap,'图片损坏或无法解码')
  const canvas=document.createElement('canvas')
  const scale=Math.min(1,2400/Math.max(bitmap.width,bitmap.height))
  canvas.width=Math.max(1,Math.round(bitmap.width*scale))
  canvas.height=Math.max(1,Math.round(bitmap.height*scale))
  const ctx=canvas.getContext('2d')
  ctx.fillStyle='#fff'
  ctx.fillRect(0,0,canvas.width,canvas.height)
  ctx.drawImage(bitmap,0,0,canvas.width,canvas.height)
  bitmap.close()
  const png=canvas.toDataURL('image/png').split(',')[1]
  canvas.width=canvas.height=0
  try{return await window.__TAURI__.core.invoke('recognize_image',{png})}
  catch(e){throw new Error(String(e))}
}

export async function extract(file){
  check(file.size,'文件为空')
  check(file.size<=12*1024*1024,'单个文件不能超过 12 MB')
  check(file.name.length<=255&&!/[/\\\p{Cc}\u2028-\u202e\u2066-\u2069]/u.test(file.name),'请简化文件名再添加')
  const ext=typeOf(file.name)
  let text,note
  if(extensions.includes(ext))text=await readText(file)
  else if(office.includes(ext)){
    text=await (await import('./office.js')).readOffice(file)
    note={docx:'正文',pptx:'幻灯片文字',xlsx:'单元格内容'}[ext]
  }else if(ext==='pdf')({text,note}=await readPDF(file))
  else if(isImage(file.name)){
    text=await recognize(file)
    note='图片识别 · 请核对'
  }else if(['doc','xls','ppt'].includes(ext))throw new Error('请另存为 .'+ext+'x 后添加')
  else throw new Error('请改用文档、表格、演示文稿或文本文件')
  check(text?.trim()&&!text.includes('\0'),'没有可读取的文字')
  check(text.length<=MAX,'文字超过 10 万字，请拆分后添加')
  return {text:text.replace(/\r\n?/g,'\n'),note}
}
