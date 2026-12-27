// Read only the document parts we display. Never unpack to disk, execute
// macros, follow external relationships, evaluate formulas or render markup.
import {inflateSync} from './vendor/fflate/inflate.js'

const MiB=1024*1024
class OfficeError extends Error{}
function requirePart(ok,message='文件已损坏或格式不匹配，请另存为未加密的 Office 文件'){
  if(!ok)throw new OfficeError(message)
}
function limit(ok){
  requirePart(ok,'文档内容过多，请拆分文件或只粘贴需要分析的部分')
}

const crcTable=Uint32Array.from({length:256},(_,i)=>{
  for(let b=0;b<8;b++)i=(i>>>1)^((i&1)?0xedb88320:0)
  return i
})
function crc32(data){
  let crc=-1
  for(let i=0;i<data.length;i++)crc=crcTable[(crc^data[i])&255]^(crc>>>8)
  return (~crc)>>>0
}

// A small ZIP central directory index allows lazy reads and limits allocation
// before decompression. Only ASCII paths of ordinary OOXML parts are used.
function archive(buffer){
  const data=new Uint8Array(buffer),view=new DataView(buffer)
  const u16=i=>view.getUint16(i,true),u32=i=>view.getUint32(i,true)
  const decoder=new TextDecoder('utf-8',{fatal:true}),names=new TextDecoder()
  let end=data.length-22
  while(end>=0&&end>=data.length-65557&&u32(end)!==0x06054b50)end--
  requirePart(end>=0&&end>=data.length-65557&&end+22+u16(end+20)===data.length)
  let at=u32(end+16)
  const count=u16(end+10),directory=at
  requirePart(u32(end+4)===0&&u16(end+8)===count&&at+u32(end+12)===end)
  limit(count<=4096)
  const parts=new Map()
  for(let i=0;i<count;i++){
    requirePart(at+46<=end&&u32(at)===0x02014b50)
    const len=u16(at+28),start=at+46
    const next=start+len+u16(at+30)+u16(at+32)
    requirePart(next<=end)
    if(len<=256){
      const name=names.decode(data.subarray(start,start+len))
      if(/^(?:word|xl|ppt)\/[a-zA-Z0-9_./-]+\.(?:xml|rels)$/.test(name)){
        requirePart(!parts.has(name))
        parts.set(name,at)
      }
    }
    at=next
  }
  requirePart(at===end)
  let total=0,compressed=0,reads=0,tags=0
  function xml(name){
    const entry=parts.get(name)
    requirePart(entry!==undefined)
    const method=u16(entry+10),packed=u32(entry+20),size=u32(entry+24),offset=u32(entry+42)
    total+=size
    compressed+=packed
    limit(++reads<=256&&size<=3*MiB&&total<=8*MiB&&compressed<=data.length)
    requirePart(!(u16(entry+8)&1)&&(method===0||method===8)&&offset+30<=directory)
    requirePart(u32(offset)===0x04034b50&&u16(offset+8)===method&&!(u16(offset+6)&1))
    const start=offset+30+u16(offset+26)+u16(offset+28)
    requirePart(start+packed<=directory&&u16(offset+26)===name.length)
    requirePart(decoder.decode(data.subarray(offset+30,offset+30+name.length))===name)
    const bytes=data.subarray(start,start+packed)
    const output=method===8?inflateSync(bytes,{out:new Uint8Array(size)}):bytes
    requirePart(size===output.length&&crc32(output)===u32(entry+16))
    const text=decoder.decode(output)
    requirePart(!/<!DOCTYPE|<!ENTITY|<\?xml-stylesheet/i.test(text))
    for(let i=text.indexOf('<');i!==-1;i=text.indexOf('<',i+1))limit(++tags<=200000)
    const doc=new DOMParser().parseFromString(text,'application/xml')
    requirePart(!doc.getElementsByTagNameNS('*','parsererror').length)
    return doc.documentElement
  }
  return {xml,parts}
}

const elements=(node,name)=>Array.from(node.getElementsByTagNameNS('*',name))
const child=(node,name)=>Array.from(node.children).find(el=>el.localName===name)
const yes=v=>v==='true'||v==='1'||v==='on'
const no=v=>v==='false'||v==='0'||v==='off'

// Slide and sheet numbers can diverge from their order in the application.
function orderedParts(zip,isSheet){
  const [dir,root,folder,prefix,tag]=isSheet?
    ['xl','workbook','worksheets','sheet','sheet']:
    ['ppt','presentation','slides','slide','sldId']
  const file=dir+'/'+root+'.xml'
  const rels=dir+'/_rels/'+root+'.xml.rels'
  const pattern=new RegExp('^'+dir+'/'+folder+'/'+prefix+'(\\d+)\\.xml$')
  const paths=[...zip.parts.keys()].filter(path=>pattern.test(path))
    .sort((a,b)=>Number(a.match(pattern)[1])-Number(b.match(pattern)[1]))
  if(!zip.parts.has(file))return paths.map(path=>({path}))
  const ids=new Map()
  if(zip.parts.has(rels)){
    for(const rel of elements(zip.xml(rels),'Relationship')){
      const target=rel.getAttribute('Target')||''
      if(rel.getAttribute('TargetMode')==='External')continue
      const path=target.startsWith('/')?target.slice(1):dir+'/'+target.replace(/^\.\//,'')
      if(pattern.test(path))ids.set(rel.getAttribute('Id'),path)
    }
  }
  const rootNode=zip.xml(file)
  const list=child(rootNode,isSheet?'sheets':'sldIdLst')
  const order=list?Array.from(list.children).filter(el=>el.localName===tag):[]
  limit(order.length<=256)
  return order.flatMap((entry,i)=>{
    if(isSheet&&['hidden','veryHidden'].includes(entry.getAttribute('state')))return []
    const id=Array.from(entry.attributes).find(a=>a.localName==='id'&&a.prefix)?.value
    const path=zip.parts.has(rels)?ids.get(id):paths[i]
    requirePart(path&&zip.parts.has(path),'无法定位正文页，请另存为标准 Office 文件')
    return [{path,name:entry.getAttribute('name')}]
  })
}

// Preserve adjacent formatting runs, paragraphs and table boundaries.
function paragraphs(root,write){
  function walk(node,depth){
    limit(depth<=96)
    const tag=node.localName
    if(['del','moveFrom','instrText','Fallback','script','style'].includes(tag))return
    if(tag==='r'){
      const props=child(node,'rPr')
      const hidden=props&&child(props,'vanish')
      if(hidden&&!no(hidden.getAttribute('w:val')))return
    }
    if(tag==='sp'&&yes(child(node,'nvSpPr')?.firstElementChild?.getAttribute('hidden')))return
    if(tag==='t'){write(node.textContent);return}
    if(tag==='br'||tag==='cr'){write('\n');return}
    if(tag==='tab'){write('\t');return}
    for(const part of node.children)walk(part,depth+1)
    if(tag==='p'&&(!['tc','txBody'].includes(node.parentElement?.localName)||node.nextElementSibling))write('\n')
    if((tag==='txBody'&&node.parentElement?.localName!=='tc')||tag==='tr')write('\n')
    if(tag==='tc'&&node.nextElementSibling?.localName==='tc')write('\t')
  }
  walk(root,0)
}

function strings(node){
  let text=''
  for(const part of node.children){
    if(part.localName==='t')text+=part.textContent
    if(part.localName==='r')text+=child(part,'t')?.textContent||''
  }
  return text
}

function spreadsheet(zip,write){
  const stringPath='xl/sharedStrings.xml'
  const shared=zip.parts.has(stringPath)?elements(zip.xml(stringPath),'si').map(strings):[]
  let cells=0,index=0
  for(const {path,name} of orderedParts(zip,true)){
    const sheet=zip.xml(path)
    const body=child(sheet,'sheetData')
    requirePart(body)
    const hidden=elements(sheet,'col').filter(c=>yes(c.getAttribute('hidden')))
    const hiddenColumns=new Uint8Array(16385)
    limit(hidden.length<=1024)
    for(const col of hidden)hiddenColumns.fill(1,Math.max(1,+col.getAttribute('min')),+col.getAttribute('max')+1)
    index++
    let started=false
    for(const row of body.children){
      if(row.localName!=='row'||yes(row.getAttribute('hidden')))continue
      let column=0,last=0
      for(const cell of row.children){
        if(cell.localName!=='c')continue
        limit(++cells<=40000)
        const ref=/^([A-Z]{1,3})\d+$/.exec(cell.getAttribute('r')||'')
        column=ref?[...ref[1]].reduce((n,c)=>26*n+c.charCodeAt(0)-64,0):column+1
        requirePart(column<=16384)
        if(hiddenColumns[column])continue
        const kind=cell.getAttribute('t')
        const raw=child(cell,'v')?.textContent??''
        let value=raw
        if(kind==='inlineStr')value=strings(child(cell,'is')||cell)
        if(kind==='s'&&raw!==''){
          requirePart(/^\d+$/.test(raw)&&+raw<shared.length)
          value=shared[+raw]
        }
        if(kind==='b'&&raw!=='')value=raw==='1'?'TRUE':'FALSE'
        if(!value&&child(cell,'f'))value='[公式无缓存值]'
        if(!value)continue
        if(!started){
          write('\n工作表 · '+(name||index)+'\n')
          started=true
        }
        const gap=column-last-(last?0:1)
        write(gap>32?'\t['+ref[1]+'] ':'\t'.repeat(Math.max(0,gap)))
        limit(value.length<=100000)
        write(value.replace(/[\t\r\n]+/g,' '))
        last=column
      }
      if(last)write('\n')
    }
  }
}

export async function readOffice(file){
  try{
    limit(file.size<=12*MiB)
    const zip=archive(await file.arrayBuffer())
    let length=0,parts=[]
    const write=text=>{
      limit((length+=text.length)<=100000)
      if(text)parts.push(text)
    }
    switch(file.name.toLowerCase().split('.').pop()){
      case 'docx':{
        const body=child(zip.xml('word/document.xml'),'body')
        requirePart(body)
        paragraphs(body,write)
        break
      }
      case 'xlsx':spreadsheet(zip,write);break
      case 'pptx':{
        let index=0
        for(const {path} of orderedParts(zip,false)){
          index++
          const slide=zip.xml(path)
          if(no(slide.getAttribute('show')))continue
          const at=parts.length
          paragraphs(slide,write)
          if(parts.slice(at).join('').trim())parts.splice(at,0,'\n第 '+index+' 页\n')
        }
        break
      }
      default:requirePart(false)
    }
    const result=parts.join('').replace(/\n{3,}/g,'\n\n').trim()
    requirePart(result,'没有可提取的正文，请粘贴文字或换一个文件')
    return result
  }catch(error){
    if(error instanceof OfficeError)throw error
    throw new OfficeError('无法读取文件，请另存为未加密的 Office 文件')
  }
}
