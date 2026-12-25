// Direct text links only. No page clicks, caller paths, redirects, credentials or
// history enumeration. The opaque object URL is confined to this tab and SW.
import { active, reviewCapable } from "./native-picture"
import type { ToolConnection } from "./native-browser-guard"
import { DOCUMENT_MIMES } from "../shared/file-formats"

const unavailable={success:false,error:"SITE_TARGET_UNAVAILABLE"}
type FileRef = {
  key: unknown; windowId: number; tabId: number; filename:string; bytes:number
  blob: string; documentId:string; current:()=>boolean; expires:number
  download?:number; pending?:boolean; basename?:string; sourceDirectory?:string
}
const files=new Map<string,FileRef>()
function prune() {
  for (const [id,f] of files) if(!f.current() || performance.now()>=f.expires) files.delete(id)
}
export function discardDownloads(tabId?:number, windowId?:number) {
  for(const [id,f] of files) if ((tabId === undefined || tabId===f.tabId) && (windowId===undefined || windowId===f.windowId)) files.delete(id)
}
export function directCapable(tab:chrome.tabs.Tab){
  return reviewCapable(tab) && typeof chrome.downloads?.download==="function" && typeof chrome.downloads?.search==="function"
}

// Chrome serializes this function into the isolated top-level document.
// The worker chooses the literal MIME and path, never a value from the DOM.
async function fetchLink(request:{url:string; path:string; label:string; filename:string; documentUrl:string; mime:string}){
  const visible = () => {
    if (document.contentType!=="text/html" || document.readyState!=="complete" ||
        document.visibilityState!=="visible" || window.top!==window || location.href!==request.documentUrl ||
        location.protocol!=="https:" || location.origin+request.path!==request.url ||
        document.links.length>512 || window.frames.length || navigator.serviceWorker?.controller) return false
    const links=Array.from(document.links).filter(a=>a instanceof HTMLAnchorElement &&
      a.innerText.trim()===request.label && a.href===request.url)
    const a=links[0]
    if(links.length!==1 || !(a instanceof HTMLAnchorElement) || !a.hasAttribute("download") ||
        ![request.url,request.path,request.path.slice(1),request.filename,"./"+request.filename].includes(a.getAttribute("href")||"") ||
        (a.download && a.download!==request.filename) || a.ping || a.target ||
        !a.checkVisibility({checkOpacity:true,checkVisibilityCSS:true})) return false
    const r=a.getBoundingClientRect()
    return r.width>=8 && r.height>=8 && r.left>=0 && r.top>=0 && r.right<=innerWidth && r.bottom<=innerHeight &&
      a.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))
  }
  if(!visible())return null
  const res=await fetch(request.url,{method:"GET",credentials:"omit",mode:"same-origin",cache:"no-store",
    redirect:"error",referrerPolicy:"no-referrer",signal:AbortSignal.timeout(6000)})
  const length=Number(res.headers.get("Content-Length"))
  const mime=res.headers.get("Content-Type")?.toLowerCase().replace(/;\s*charset=utf-8$/,"")
  if(res.status!==200 || res.redirected || res.url!==request.url || !res.body ||
    mime!==request.mime ||
    res.headers.has("Content-Encoding") || !Number.isSafeInteger(length) || length<1 || length>262144) {
    await res.body?.cancel()
    return null
  }
  const data=new Uint8Array(await res.arrayBuffer())
  if(data.length!==length || !visible())return null
  const text=new TextDecoder("utf-8",{fatal:true}).decode(data)
  const unsafe=(s:string)=>/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\u202a-\u202e\u2066-\u2069]/.test(s) ||
      /<(?:!doctype|html|script|svg)\b|cmspark-rust-v1\.|cmg_[a-f0-9]{64}/i.test(s)
  if(unsafe(text))return null
  if(mime==="application/json"){
    // Check decoded string values and property names as well as the bytes.
    try {
      const result=JSON.parse(text,(key,value)=>{
        if(unsafe(key) || (typeof value==="string" && unsafe(value))) throw Error("unsafe")
        return value
      })
      if(!result || typeof result!=="object") return null
    } catch { return null }
  } else if(mime==="text/csv"){
    // A deliberately small, unquoted rectangular table. No alternative
    // delimiters, leading formula operators, separator directives or escapes.
    const rows=text.replace(/\r?\n$/,"").split(/\r?\n/)
    const width=rows[0].split(",").length
    if(width<2 || width>256 || rows.length>10000 || /[;"|\t\r]/.test(rows.join("")))return null
    for(const row of rows){
      const cells=row.split(",")
      if(cells.length!==width || cells.some(cell=>cell!=="" && !/^[\p{L}\p{N}]/u.test(cell.normalize("NFKC"))))return null
    }
  } else if(mime==="text/markdown"){
    // Plain headings, paragraphs and lists. Avoid embedded resources, links,
    // directives, executable fences, front matter and raw HTML.
    if(/[<>\[\]{}\\\x60~]|(?:https?|file|data|javascript|mailto):|^[ \t]*(?:---|\+\+\+|:::)/im.test(text))return null
  }
  const blob=URL.createObjectURL(new Blob([data],{type:mime}))
  setTimeout(()=>URL.revokeObjectURL(blob),60_000)
  return {bytes:length,blob}
}

// Match only a single ID returned to this extension by its own explicit
// download call. A completed item does not prove the file was left unmodified.
async function completed(file:FileRef) {
  if(!Number.isInteger(file.download))return false
  const results=await chrome.downloads.search({id:file.download})
  if(!results.length)return false
  const item=results[0]
  if(results.length!==1 || item.id!==file.download || item.incognito || item.url!==file.blob) return false
  // onCreated may precede Chrome populating byExtensionId. Only the complete
  // item, re-read by id, can ever satisfy the receipt.
  if(item.state==="in_progress")return undefined
  if(item.byExtensionId!==chrome.runtime.id || (item.finalUrl && item.finalUrl!==file.blob) ||
      item.danger!=="safe") return false
  const basename=item.filename.split(/[\\/]/).pop()
  const [stem,ext]=file.filename.split(".")
  const safe=item.state==="complete" && item.exists && item.fileSize===file.bytes && !!basename &&
    (basename===file.filename || new RegExp("^"+stem+" \\([1-9][0-9]{0,5}\\)\\."+ext+"$").test(basename))
  if(!safe || !basename || (file.basename && file.basename!==basename))return false
  file.basename=basename
  return true
}

export async function nativeDownload(scope:ToolConnection,name:string,p:Record<string,unknown>,matches:()=>Promise<boolean>) {
  const tabId=Number(p.tabId), filename=p.filenameHint
  if(typeof filename!=="string" || !/^[A-Za-z0-9][A-Za-z0-9_-]{0,63}\.(?:txt|md|json|csv)$/.test(filename) ||
    /^(?:con|nul|aux|prn|com\d|lpt\d)\./i.test(filename)) return unavailable
  const ext=filename.split(".")[1]
  const mime=ext==="json"?"application/json":DOCUMENT_MIMES[ext]
  const dir=p.sourceDirectory
  if(Object.hasOwn(p,"sourceDirectory") && (name!=="browser_download" || typeof dir!=="string" ||
    !["docs","files","downloads","reports"].includes(dir))) return unavailable
  const source=typeof dir==="string"?{sourceDirectory:dir}:{}
  const extra=typeof dir==="string"?1:0
  const current=async (file?:FileRef) => {
    if(!scope.current() || (file && (!file.current() || file.tabId!==tabId || file.filename!==filename ||
      file.key!==scope.navigationKey || performance.now()>=file.expires)))return
    const tab=await active(tabId,file?.windowId)
    if(tab && directCapable(tab) && await matches() && scope.current())return tab
  }
  try {
    prune()
    const lookup=name==="downloads_find"
    if(!lookup && !Object.hasOwn(p,"native_download")){
      if(Object.keys(p).length!==3+extra || typeof p.text!=="string" || !p.text || [...p.text].length>80 || files.size>=32)return unavailable
      const tab=await current()
      if(!tab?.url)return unavailable
      const origin=new URL(tab.url).origin
      const path=(source.sourceDirectory?"/"+source.sourceDirectory:"")+"/"+filename
      const frames=await chrome.scripting.executeScript({
        target:{tabId,frameIds:[0]},world:"ISOLATED",func:fetchLink,
        args:[{url:origin+path,path,mime,documentUrl:tab.url,label:p.text,filename}],
      })
      const f=frames[0], result=f?.result
      if(frames.length!==1 || f.frameId!==0 || !f.documentId || !result ||
          !result.blob.startsWith("blob:"+origin+"/") || !await current() || files.size>=32)return unavailable
      const ticket=crypto.randomUUID()
      files.set(ticket,{key:scope.navigationKey,windowId:tab.windowId,tabId,filename,...source,...result,
        documentId:f.documentId,expires:performance.now()+60_000,current:scope.current})
      setTimeout(prune,60001)
      return {success:true,data:{ticket,tabId,filename,bytes:result.bytes,...source}}
    }
    const ticket=lookup?p.saved_download:p.native_download
    if(typeof ticket!=="string" || Object.keys(p).length!==(lookup?3:4+extra))return unavailable
    const file=files.get(ticket)
    if(!file || !await current(file) || files.get(ticket)!==file || file.pending)return unavailable
    if(lookup){
      if(file.download===undefined)return unavailable
      const exists=(await completed(file))===true
      return await current(file) && files.get(ticket)===file ? {success:true,data:{tabId,ticket,exists}}:unavailable
    }
    if(p.bytes!==file.bytes || source.sourceDirectory!==file.sourceDirectory || file.download!==undefined)return unavailable
    file.pending=true
    const frames=await chrome.scripting.executeScript({target:{tabId,documentIds:[file.documentId]},world:"ISOLATED",
      func:()=>window.top===window && document.visibilityState==="visible"})
    if(frames.length!==1 || !frames[0].result || !await current(file) || files.get(ticket)!==file)return unavailable
    const id=await chrome.downloads.download({url:file.blob,filename,conflictAction:"uniquify",saveAs:false})
    if(!Number.isSafeInteger(id) || id<0)return unavailable
    file.download=id
    const until=performance.now()+7000
    while(performance.now()<until && file.current() && files.get(ticket)===file){
      const done=await completed(file)
      if(done!==undefined){
        if(!done || !await current(file) || files.get(ticket)!==file)return unavailable
        file.pending=false
        file.expires=performance.now()+180_000
        setTimeout(prune,180001)
        const v1Native =
          scope.native &&
          typeof scope.supportsV2 === "function" &&
          !scope.supportsV2("receipt_v2")
        return v1Native
          ? {success:true,data:{tabId,ticket,filename:file.basename,bytes:file.bytes,state:"completed",...source}}
          : {success:true,dispatched:true,data:{dispatched:"browser_download",tabId,ticket,filename:file.basename,bytes:file.bytes,state:"completed",...source}}
      }
      await new Promise(resolve=>setTimeout(resolve,100))
    }
  } catch { /* no fallback to legacy click or Chrome history queries */ }
  return unavailable
}
