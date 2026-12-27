// A private pipe inherited by one freshly spawned Chrome for Testing process.
// No TCP debugging endpoint or existing Chrome profile is ever used.
import { createHash } from "node:crypto"
import { setTimeout as delay } from "node:timers/promises"

export function extensionId(DIR) {
  const normalizedDir = process.platform === "win32" ? DIR.replace(/^[a-z]:/, (m) => m.toUpperCase()) : DIR
  const extBytes = Buffer.from(normalizedDir, process.platform === "win32" ? "utf16le" : "utf8")
  return createHash('sha256').update(extBytes).digest('hex').slice(0,32).replace(/./g,x=>String.fromCharCode(97+parseInt(x,16)))
}

export async function wait(label,f,ms=6000){
 const end=Date.now()+ms
 while(Date.now()<end){const r=await f();if(r)return r;await delay(75)}
 throw new Error('timeout '+label)
}

export function chromePipe(chrome) {
  let seq=1,buf=''
  const callbacks=new Map()
  chrome.stdio[4].setEncoding('utf8')
  chrome.stdio[4].on('data',c=>{
   let records=(buf+c).split('\x00');buf=records.pop()
   for(const row of records){
     const r=JSON.parse(row);const cb=callbacks.get(r.id)
     if(!cb)continue
     callbacks.delete(r.id);clearTimeout(cb.timer)
     if(r.error)cb.reject(new Error(cb.method+': '+r.error.message))
     else cb.resolve(r.result)
   }
  })
  function send(method,params={},sessionId){
   const id=seq++
   return new Promise((resolve,reject)=>{
    const timer=setTimeout(()=>{callbacks.delete(id);reject(new Error('CDP timeout '+method))},5500)
    callbacks.set(id,{method,resolve,reject,timer})
    chrome.stdio[3].write(JSON.stringify({id,method,params,sessionId})+'\x00')
   })
  }
  const targets=async()=>(await send('Target.getTargets')).targetInfos
  const findTarget=async(url)=>(await targets()).find(t=>t.url===url)
  const attach=async targetId=>(await send('Target.attachToTarget',{targetId,flatten:true})).sessionId
  async function read(s,expr){
   const r=await send('Runtime.evaluate',{expression:expr,returnByValue:true,awaitPromise:true},s)
   if(r.exceptionDetails)throw new Error('read DOM '+r.exceptionDetails.exception?.description)
   return r.result.value
  }
  const inspect=s=>read(s,'({path:location.pathname,alert:document.querySelector("[role=alert]")?.textContent,visible:!document.hidden,focus:document.hasFocus(),state:document.readyState,title:document.title,buttons:[...document.querySelectorAll("button")].filter(b=>b.offsetWidth).map(b=>b.textContent.trim()||b.title||b.ariaLabel).slice(0,35)})')
  const buttons=(s,text)=>read(s,'[...document.querySelectorAll("button")].some(b=>b.offsetWidth && b.textContent.trim()==='+JSON.stringify(text)+')')
  async function click(s,name,selector=false){
   let point=await wait('visible button '+name,()=>read(s, `(()=>{const e=${selector||name.startsWith('#')?'document.querySelector('+JSON.stringify(name)+')':'[...document.querySelectorAll("button")].find(b=>b.textContent.trim()==='+JSON.stringify(name)+'&&b.offsetWidth&&!b.disabled&&b.getAttribute("aria-disabled")!=="true")'};if(!e)return null;e.scrollIntoView({block:"center",behavior:"instant"});const r=e.getBoundingClientRect(),x=r.x+r.width/2,y=r.y+r.height/2;return e.contains(document.elementFromPoint(x,y))?{x,y}:null})()`))
   await send('Input.dispatchMouseEvent',{type:'mouseMoved',...point},s)
   await send('Input.dispatchMouseEvent',{type:'mousePressed',button:'left',buttons:1,clickCount:1,...point},s)
   await send('Input.dispatchMouseEvent',{type:'mouseReleased',button:'left',buttons:0,clickCount:1,...point},s).catch(e=>{if(name!=='打开侧边栏')throw e})
   await delay(110)
  }
  return { send, targets, findTarget, attach, read, inspect, buttons, click }
}
