import {spawn} from 'node:child_process'
import {createHash,createPrivateKey,X509Certificate} from 'node:crypto'
import {mkdtempSync,realpathSync,rmSync} from 'node:fs'
import http from 'node:http'
import https from 'node:https'
import {createInterface} from 'node:readline'
import {once} from 'node:events'
import {setTimeout as delay} from 'node:timers/promises'
import assert from 'node:assert/strict'

import { tmpdir } from "node:os"
import { join,resolve } from "node:path"
import { fileURLToPath } from "node:url"
const DIR=realpathSync(process.env.CMSPARK_TEST_EXTENSION || fileURLToPath(new URL("../../../chrome-extension/build/chrome-mv3-prod",import.meta.url)))
const normalizedDir = process.platform === "win32" ? DIR.replace(/^[a-z]:/, (m) => m.toUpperCase()) : DIR
const extBytes = Buffer.from(normalizedDir, process.platform === "win32" ? "utf16le" : "utf8")
const profile=realpathSync(mkdtempSync(join(tmpdir(),"cm-host-"))), ext=createHash('sha256').update(extBytes).digest('hex').slice(0,32).replace(/./g,x=>String.fromCharCode(97+parseInt(x,16)))
const browserPath=process.env.CMSPARK_TEST_CHROME
assert(browserPath && process.argv[2],"set CMSPARK_TEST_CHROME to Chrome for Testing and provide the Rust test executable")
const shown=process.argv.includes('--shown')
const pass=(s)=>console.log('PASS',s)
async function wait(label,f,ms=6000){
 const end=Date.now()+ms
 while(Date.now()<end){const r=await f();if(r)return r;await delay(75)}
 throw new Error('timeout '+label)
}
const siteVisits=[]
const serve=(req,res)=>{
 const url=req.url.split('?')[0]
 siteVisits.push(url)
 res.writeHead(200,{'Content-Type':'text/html; charset=utf-8','Cache-Control':'no-store'})
 switch(url){
 case '/next':res.end('<title>Next page</title><p>Visited synthetic destination</p>');break
 case '/private':res.end('<title>Private fixture</title><p>DO_NOT_SHARE</p><input type=password hidden value="SYNTHETIC_SECRET">');break
 case '/other':res.end('<title>Other tab</title><p>OTHER_TAB_MUST_NOT_BE_SHARED</p>');break
 default:res.end('<!doctype html><html><title>CMspark isolated fixture</title><body><main><h1>Public heading</h1><p>LOOPBACK_VISIBLE_TEXT</p><input type="text" value="PRIVATE_FORM_VALUE"><p hidden>HIDDEN_MUST_NOT_APPEAR</p><a href="/next">Read details</a><a href="/next?private=QUERY">With query</a><a href="#header">Anchor</a><a href="http://127.0.0.1:1/other">Cross origin</a></main></body></html>')
 }
}
let denied=0
const block=http.createServer((req,res)=>{denied++;res.writeHead(403);res.end()})
// A background probe can abandon the rejected tunnel before the proxy
// flushes its 403. Never suppress errors on site, model or extension sockets.
let abandoned=0
for(const kind of ['connect','upgrade'])block.on(kind,(_req,socket)=>{
 denied++
 socket.on('error',e=>{
   if(e.code==='ECONNRESET'){abandoned++;return}
   console.error('Unexpected refusal socket error',e)
   process.exitCode=1
 })
 socket.end('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n')
})
block.listen(0,'127.0.0.1');await once(block,'listening')
const localEnv={HOME:profile,TMPDIR:profile,PATH:process.env.PATH,SystemRoot:process.env.SystemRoot}

const calls=[]
const cruiseCalls=[]
let origin=""
const model=http.createServer(async(req,res)=>{
 let body=""
 for await(const buf of req)body+=buf
 const request=JSON.parse(body)
 if(request.stream===false && request.messages.some(m=>m.role==="user" && m.content==="巡航测试")){
   const results=request.messages.filter(m=>m.role==="tool").map(m=>JSON.parse(m.content))
   const first=results[0]?.data
   const source=Array.isArray(first) && first.find(t=>t.origin===origin)
   const name=results.length===0?"list_tabs":results.length===1 && source?"get_page_text":""
   const args=name==="get_page_text"?{tabId:source.id}:{}
   if(name)cruiseCalls.push(name)
   const complete=JSON.stringify(results.at(-1)?.data||{}).includes("LOOPBACK_VISIBLE_TEXT")
   const message=name?{role:"assistant",content:null,tool_calls:[{id:"c-"+results.length,type:"function",function:{name,arguments:JSON.stringify(args)}}]}:
       {role:"assistant",content:complete?"巡航已读取合成页":"巡航未读取合成页"}
   res.writeHead(200,{"Content-Type":"application/json"})
   res.end(JSON.stringify({choices:[{index:0,finish_reason:name?"tool_calls":"stop",message}]}))
   return
 }
 calls.push(request.messages.at(-1).content)
 res.writeHead(200,{"Content-Type":"text/event-stream"})
 res.end('data: {"choices":[{"delta":{"content":"真实侧栏应答"},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')
})
model.listen(0,"127.0.0.1")
await once(model,"listening")
const rust=spawn(resolve(process.argv[2]),['--exact','host::tests::paired_workspace','--ignored','--nocapture'],{
 env:{...localEnv,CMSPARK_HOST_FIXTURE:"isolated",CMSPARK_HOST_EXTENSION:ext,CMSPARK_HOST_MODEL:"http://127.0.0.1:"+model.address().port+"/v1"},
 cwd:profile,stdio:["pipe","pipe","inherit"]
})
const records=[]
createInterface({input:rust.stdout}).on("line",line=>{
 if(line.startsWith("NATIVE "))records.push(JSON.parse(line.slice(7)))
})
const pairing=(await wait("Rust service",()=>records.find(m=>m.key))).key
rust.stdin.write("loopback-certificate\n")
const material=await wait("loopback certificate",()=>records.find(v=>v.action==="loopback-certificate"))
const cert=new X509Certificate(Buffer.from(material.cert))
const localKey=createPrivateKey({key:Buffer.from(material.pkcs8),format:"der",type:"pkcs8"})
const pin=createHash("sha256").update(cert.publicKey.export({type:"spki",format:"der"})).digest("base64")
const site=https.createServer({cert:cert.toString(),key:localKey.export({format:"pem",type:"pkcs8"})},serve)
site.listen(0,'127.0.0.1');await once(site,'listening')
origin='https://127.0.0.1:'+site.address().port
const ports=[site.address().port,Number(pairing.split(".").at(-1))]
const args=[...(!shown?['--headless=new']:[]),'--ignore-certificate-errors-spki-list='+pin,'--remote-debugging-pipe','--user-data-dir='+profile,'--load-extension='+DIR,'--no-default-browser-check','--no-first-run','--disable-background-networking','--disable-sync','--disable-component-update','--disable-default-apps','--disable-domain-reliability','--password-store=basic','--use-mock-keychain','--mute-audio','--window-size=1280,940','--proxy-server=http://127.0.0.1:'+block.address().port,'--proxy-bypass-list=<-loopback>;'+ports.map(n=>'127.0.0.1:'+n).join(';'),'--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',origin+'/']
const chrome=spawn(browserPath,args,{env:localEnv,stdio:['ignore','ignore','pipe','pipe','pipe']})
chrome.stderr.resume()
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
async function click(s,name){
 let point=await wait('visible button '+name,()=>read(s, `(()=>{const e=${name.startsWith('#')?'document.querySelector('+JSON.stringify(name)+')':'[...document.querySelectorAll("button")].find(b=>b.textContent.trim()==='+JSON.stringify(name)+'&&b.offsetWidth&&!b.disabled&&b.getAttribute("aria-disabled")!=="true")'};if(!e)return null;e.scrollIntoView({block:"center",behavior:"instant"});const r=e.getBoundingClientRect(),x=r.x+r.width/2,y=r.y+r.height/2;return e.contains(document.elementFromPoint(x,y))?{x,y}:null})()`))
 await send('Input.dispatchMouseEvent',{type:'mouseMoved',...point},s)
 await send('Input.dispatchMouseEvent',{type:'mousePressed',button:'left',buttons:1,clickCount:1,...point},s)
 await send('Input.dispatchMouseEvent',{type:'mouseReleased',button:'left',buttons:0,clickCount:1,...point},s).catch(e=>{if(name!=='打开侧边栏')throw e})
 await delay(110)
}
let panel,web,webId
const extBase='chrome-extension://'+ext+'/'
async function pageText(s){return read(s,'document.body?.innerText||""')}
async function setup(){
 console.log('Browser', (await send('Browser.getVersion')).product,'headed',shown,'extension',ext)
 const worker=await wait('MV3 worker',()=>findTarget(extBase+'static/background/index.js'),8500)
 assert.equal(worker.type,'service_worker');pass('MV3 service worker loaded from production build')
 const top=await wait('synthetic page',()=>findTarget(origin+'/'));webId=top.targetId
 web=await attach(webId)
 await wait('fixture',async()=>(await pageText(web)).includes('LOOPBACK_VISIBLE_TEXT'))
 const popupId=(await send('Target.createTarget',{url:extBase+'popup.html'})).targetId
 const popup=await attach(popupId)
 await wait('popup rendered',()=>buttons(popup,'打开侧边栏'))
 console.log('Popup',await inspect(popup))
 await click(popup,'打开侧边栏')
 const target=await wait('real sidepanel',()=>findTarget(extBase+'sidepanel.html')).catch(async error=>{
    console.error('Popup after click',await inspect(popup).catch(()=>null))
    throw error
 })
 panel=await attach(target.targetId)
 await wait('side panel rendered',async()=>(await pageText(panel)).length>6,9000)
 await delay(1250)
 console.log('Panel',target.type,await inspect(panel))
 console.log('Window',await read(panel,'chrome.windows.getCurrent().then(w=>({focused:w.focused,normal:w.type==="normal"}))'))
 console.log('Active site',await read(panel,'chrome.tabs.query({active:true,currentWindow:true}).then(t=>t[0]?.url)').then(u=>u===origin+'/'))
 pass('Chrome popup opened actual sidepanel.html through sidePanel API')
}
try{
 await setup()

 await read(panel,'(()=>{window.frameTypes=[];chrome.runtime.onMessage.addListener(m=>{window.frameTypes.push([m.type,m.thread_id??m.thread?.id,m.error,m.request_type])})})()')
 const paired=await read(panel,'chrome.runtime.sendMessage({type:"ws.setSecret",secret:'+JSON.stringify(pairing)+'})')
 assert.equal(paired?.ok,true)
 await delay(1400)

 await read(panel,'document.querySelector("textarea").id="real-composer"')
 await click(panel,"#real-composer")
 await send('Input.insertText',{text:"真实侧栏问题"},panel)
 await delay(200)
 assert.equal(await read(panel,'document.querySelector("textarea").value'),"真实侧栏问题")
 await click(panel,"开始第一则对话")
 await wait("created",async()=>!(await buttons(panel,"开始第一则对话")))
 assert.equal(calls.length,0)
 assert.equal(await read(panel,'document.querySelector("textarea").value'),"真实侧栏问题")
 await read(panel,'document.querySelector("textarea").id="real-composer"')
 await click(panel,"#real-composer")
 await send("Input.dispatchKeyEvent",{type:"rawKeyDown",key:"Enter",code:"Enter",windowsVirtualKeyCode:13},panel)
 await send("Input.dispatchKeyEvent",{type:"keyUp",key:"Enter",code:"Enter",windowsVirtualKeyCode:13},panel)
 await wait("real side panel response",async()=>(await pageText(panel)).includes("真实侧栏应答"))
 assert.equal(calls.length,1)
 assert.equal(calls[0],"真实侧栏问题")
 const txt=await read(panel,'document.querySelector(".cm-chat-content").innerText')
 assert.equal(txt.split("真实侧栏问题").length,2)
 assert.equal(txt.split("真实侧栏应答").length,2)
 pass("one composed question, one actual local HTTP request, one visible streamed reply")
 rust.stdin.write("desktop\n")
 await wait("desktop commit",()=>calls.length===2)
 await delay(450)
 assert.deepEqual(await read(panel,'window.frameTypes.filter(v=>v[2]).map(v=>v[3])'),[])
 const thread=await read(panel,'window.frameTypes.filter(m=>m[0]==="chat.done").at(-1)?.[1]')
 assert(thread)
 await read(panel,'chrome.runtime.sendMessage({type:"thread.select",threadId:'+JSON.stringify(thread)+'})')
 await wait("desktop history",()=>read(panel,'window.frameTypes.some(v=>v[0]==="thread.messages"&&v[1]==='+JSON.stringify(thread)+')'))
 assert.equal(await read(panel,'document.querySelector(".cm-chat-content").innerText.includes("desktop")'),false)
 pass("desktop commit visible over authenticated MV3, stale selection cannot replace current thread")

 // History replaces the composer. Its menu must still have room to render.
 await read(panel,'document.querySelector(".cm-thread-manager-trigger").id="show-history"')
 await click(panel,"#show-history")
 await read(panel,'document.querySelector(".cm-thread-management-title [aria-haspopup=menu]").id="manage-history"')
 await click(panel,"#manage-history")
 await wait("visible management menu",()=>read(panel,'document.querySelector(".cm-history-menu")?.clientHeight>120'))
 await send("Input.dispatchKeyEvent",{type:"rawKeyDown",key:"Escape",code:"Escape",windowsVirtualKeyCode:27},panel)
 await send("Input.dispatchKeyEvent",{type:"keyUp",key:"Escape",code:"Escape",windowsVirtualKeyCode:27},panel)
 await wait("menu returns focus",()=>read(panel,'document.activeElement?.id==="manage-history" && !document.querySelector(".cm-history-menu")'))
 await read(panel,'document.querySelector(".cm-thread-management-title [aria-label=关闭历史对话]").id="close-history"')
 await click(panel,"#close-history")
 pass("history menu remains usable with the composer hidden and restores focus")

 const byId=id=>'[data-testid="'+id+'"]'
 const cruise=id=>'composer-cruise-'+id
 const visibleControl=async id=>{
   const selector=JSON.stringify(byId(id))
   await wait("control "+id,()=>read(panel,`(()=>{const b=document.querySelector(${selector});if(!b?.offsetWidth)return false;b.id=${JSON.stringify(id)};return true})()`))
   await click(panel,"#"+id)
 }
 await visibleControl(cruise("chip"))
 for(const slot of ["off","browser","full","full_protocol"]){
   assert(await read(panel,`!!document.querySelector('${byId(cruise("slot-"+slot))}')?.offsetWidth`))
 }
 await visibleControl(cruise("slot-browser"))
 await visibleControl(cruise("phrase"))
 assert(await read(panel,`document.querySelector('${byId(cruise("arm-confirm"))}').disabled`))
 await send("Input.insertText",{text:"我了解风险"},panel)
 // §3.3C site-limited cruise MUST keep arm-confirm disabled until 1-8 HTTPS sites are supplied.
 assert(await read(panel,`document.querySelector('${byId(cruise("arm-confirm"))}').disabled`))
 await visibleControl(cruise("sites"))
 await send("Input.insertText",{text:origin},panel)
 await visibleControl(cruise("phrase"))
 await send("Input.insertText",{text:"我了解风险"},panel)
 await visibleControl(cruise("arm-confirm"))
 const chipTitle=()=>read(panel,`document.querySelector('${byId(cruise("chip"))}').title`)
 await wait("desktop approval pending",async()=>(await chipTitle()).includes("等待桌面"))
 assert((await chipTitle()).includes("每次确认"))
 rust.stdin.write("grant-fixture-disclosure\n")
 await wait("fixture disclosure grant",()=>records.find(v=>v.action==="grant-fixture-disclosure"))
 rust.stdin.write("approve-cruise\n")
 await wait("desktop grant",async()=>(await chipTitle()).includes("300 次"))
 if(await read(panel,`!!document.querySelector('${byId(cruise("menu"))}')?.offsetWidth`))await visibleControl(cruise("chip"))
 const confirmations=()=>read(panel,'window.frameTypes.filter(m=>m[0]==="security.confirmation.request").length')
 const before=await confirmations()
 await click(panel,"#real-composer")
 await send("Input.insertText",{text:"巡航测试"},panel)
 await send("Input.dispatchKeyEvent",{type:"rawKeyDown",key:"Enter",code:"Enter",windowsVirtualKeyCode:13},panel)
 await send("Input.dispatchKeyEvent",{type:"keyUp",key:"Enter",code:"Enter",windowsVirtualKeyCode:13},panel)
 // Under site-limited cruise (§3.3C), `list_tabs` STILL requires 1 manual confirmation while
 // `get_page_text` on the allowed HTTPS site executes autonomously without a second prompt!
 await wait("list_tabs manual confirmation",async()=>(await confirmations())===before+1)
 const cockpitTarget=await wait("cockpit confirmation window",()=>findTarget(extBase+"tabs/cockpit.html"))
 const cockpit=await attach(cockpitTarget.targetId)
 const code=await wait("list_tabs nonce",()=>read(cockpit,'(()=>{const s=document.querySelector("input[maxlength=\\"6\\"]")?.closest("section");return s?.innerText.includes("确认抬升 · list_tabs") && s.innerText.match(/不可粘贴）：([A-F0-9]{6})/)?.[1]})()'))
 await click(cockpit,'#nonce-field').catch(async()=>{
   await read(cockpit,'document.querySelector("input[maxlength=\\"6\\"]").id="nonce-field"')
   await click(cockpit,'#nonce-field')
 })
 for(const key of code){
   await send("Input.dispatchKeyEvent",{type:"keyDown",key,text:key},cockpit)
   await send("Input.dispatchKeyEvent",{type:"keyUp",key},cockpit)
 }
 await click(cockpit,"允许")
 await wait("site-limited autonomous page read",async()=>(await pageText(panel)).includes("巡航已读取合成页"))
 assert.deepEqual(cruiseCalls,["list_tabs","get_page_text"])
 assert.equal(await confirmations(),before+1)
 await wait("usage",async()=>(await chipTitle()).includes("299 次"))
 await visibleControl("native-cruise-revoke")
 await wait("downgrade",async()=>(await chipTitle()).includes("每次确认"))
 pass("opt-in site-limited browser cruise confirms list_tabs once, executes scoped page read without confirmation, and revokes from the composer")

 // The model shortcut must reflect the paired desktop, even when the user
 // prepares another connection. A protocol choice cannot change live routing.
 await read(panel,'document.querySelector(".cm-chat-model").id="chat-settings"')
 await click(panel,"#chat-settings")
 await wait("live desktop chat model",()=>read(panel,'document.querySelector(".cm-native-chat-current strong")?.textContent==="fixture"'))
 const protocolSelect='document.querySelector(".cm-native-chat-protocol select")'
 assert.deepEqual(await read(panel,`Array.from(${protocolSelect}.options,o=>o.value)`),["local","openai","responses","anthropic","gemini"])
 assert.equal(await read(panel,`${protocolSelect}.value`),"local")
 await click(panel,"测试当前连接")
 await wait("current model probe",()=>read(panel,'document.querySelector(".cm-native-chat [role=status]")?.textContent.includes("当前模型连接成功")'))
 assert.match(calls[2],/连接测试/)
 const afterProbe = calls.length
 for(const protocol of ["responses","gemini"]){
   await read(panel,`(()=>{const select=${protocolSelect};select.value=${JSON.stringify(protocol)};select.dispatchEvent(new Event('change',{bubbles:true}))})()`)
   assert.equal(await read(panel,`${protocolSelect}.value`),protocol)
   assert.equal(await read(panel,'document.querySelector(".cm-native-chat-current strong").textContent'),"fixture")
   assert.equal(await read(panel,'!!document.querySelector(".cm-native-chat input[type=password]")'),false)
 }
 await click(panel,"在桌面端配置")
 await wait("desktop acknowledged model setup",()=>read(panel,'document.querySelector(".cm-native-chat [role=status]")?.textContent.includes("已打开")'))
 assert.equal(await read(panel,'document.querySelector(".cm-native-chat-current strong").textContent'),"fixture")
 assert.equal(calls.length,afterProbe)
 pass("five chat protocols and an acknowledged Gemini handoff, with no model switch or inference")
}catch(e){
 console.error("FAIL",e.stack)
 if(panel)console.log("events",calls.length,JSON.stringify(await read(panel,"window.frameTypes")).slice(-1200))
 if(chrome.exitCode===null){
   console.log('Targets',await targets().then(ts=>ts.map(t=>[t.type,t.url.split('?')[0].slice(0,122)])).catch(()=>[]))
   if(panel)console.log('Visible',await inspect(panel).catch(()=>null),await pageText(panel).then(s=>s.slice(0,440)).catch(()=>null))
 }
 process.exitCode=1
}finally{
 console.log('Denied outside fixture allowlist:',denied,'abandoned tunnels:',abandoned)
 if(chrome.exitCode===null){await send('Browser.close').catch(()=>null);await Promise.race([once(chrome,'exit'),delay(950)]);if(chrome.exitCode===null)chrome.kill()}
 const exited=rust.exitCode==null ? once(rust,"exit") : Promise.resolve()
 rust.stdin.end("quit\n");await exited
 model.closeAllConnections();model.close();rmSync(profile,{recursive:true,force:true});site.closeAllConnections();site.close();block.closeAllConnections();block.close()
}
