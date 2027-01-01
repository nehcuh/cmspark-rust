import {spawn} from 'node:child_process'
import {createHash,createPrivateKey,X509Certificate} from 'node:crypto'
import {mkdtempSync,realpathSync,rmSync,readFileSync} from 'node:fs'
import http from 'node:http'
import https from 'node:https'
import {createInterface} from 'node:readline'
import {once} from 'node:events'
import {setTimeout as delay} from 'node:timers/promises'
import assert from 'node:assert/strict'

import { tmpdir } from "node:os"
import { join,resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { chromePipe, extensionId, wait } from "./installed-chrome-pipe.mjs"
import { inlineReview } from "./browser-inline-review.mjs"

if (process.argv.some(a=>["--local-steps","--local-handoff","--inject-504"].includes(a)) &&
    (process.argv[2]?.startsWith("--") || process.argv[3]!=="--browser-window"))
  throw Error("Use host-chrome.mjs <test-host> --browser-window --continuous with a local scenario")

if (process.argv[2] === "--installed") {
  const manualAcp = process.argv.includes("--acp")
  try {
    if (manualAcp) {
      const { checkInstalledAcp } = await import("./installed-acp-manual.mjs")
      checkInstalledAcp()
    }
    const { runInstalled } = await import("./installed-chrome-steps.mjs")
    await runInstalled()
  } catch (error) {
    if (!manualAcp) throw error
    const reason = error?.code === "ACP_QA" || error?.message?.startsWith("Use CMSPARK_TEST_INSTALLED_ACP") ? error.message :
      error?.code === "EEXIST" ? "choose a new steps file under TEMP" :
      ["timeout production MV3", "timeout synthetic page", "timeout local HTTPS certificate and page",
       "timeout visible button 打开侧边栏", "timeout actual side panel", "timeout pairing prompt or saved QA binding"].includes(error?.message)
        ? error.message : error?.message?.startsWith("timeout ") ? "installed panel did not become ready" :
      "check Chrome for Testing, the production extension, loopback ports and steps file"
    console.log("FAIL installed-acp", reason)
    process.exitCode = 1
  }
} else if (process.argv[3] === "--browser-window") {
  const { runWindowFixture } = await import("./installed-chrome-steps.mjs")
  await runWindowFixture(resolve(process.argv[2]))
} else {
const DIR=realpathSync(process.env.CMSPARK_TEST_EXTENSION || fileURLToPath(new URL("../../../chrome-extension/build/chrome-mv3-prod",import.meta.url)))
const profile=realpathSync(mkdtempSync(join(tmpdir(),"cm-host-"))), ext=extensionId(DIR)
const browserPath=process.env.CMSPARK_TEST_CHROME
assert(browserPath && process.argv[2],"set CMSPARK_TEST_CHROME to Chrome for Testing and provide the Rust test executable")
const shown=process.argv.includes('--shown')
const pass=(s)=>console.log('PASS',s)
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
const localEnv={HOME:profile,TMPDIR:profile,TEMP:profile,TMP:profile,USERPROFILE:profile,LOCALAPPDATA:profile,APPDATA:profile,PATH:process.env.PATH,SystemRoot:process.env.SystemRoot}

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
 env:{...localEnv,CMSPARK_HOST_FIXTURE:"isolated",CMSPARK_HOST_MODEL:"http://127.0.0.1:"+model.address().port+"/v1"},
 cwd:profile,stdio:["pipe","pipe","inherit"]
})
const records=[]
createInterface({input:rust.stdout}).on("line",line=>{
 if(line.startsWith("NATIVE "))records.push(JSON.parse(line.slice(7)))
})
const pairing=(await wait("desktop Pair button copied the invitation",()=>records.find(m=>m.source==="pair-button"))).key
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
const {send,targets,findTarget,attach,read,inspect,buttons,click}=chromePipe(chrome)
let panel,web,webId
const extBase='chrome-extension://'+ext+'/'
async function pageText(s){return read(s,'document.body?.innerText||""')}
async function setup(){
 console.log('Browser', (await send('Browser.getVersion')).product,'headed',shown,'extension',ext)
 const entry=JSON.parse(readFileSync(join(DIR,'manifest.json'),'utf8')).background.service_worker
 const worker=await wait('MV3 worker',()=>findTarget(extBase+entry),8500)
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
 // Deliver one synthetic paste to the actual field. Do not read or change the system clipboard.
 await wait("first pairing field",()=>read(panel,'!!document.querySelector("[data-testid=pairing-code-banner]")?.offsetWidth'))
 const pasted=await read(panel,`(()=>{
   const field=document.querySelector("[data-testid=pairing-code-banner]")
   field.focus()
   const clipboardData=new DataTransfer()
   clipboardData.setData("text/plain",${JSON.stringify(pairing)})
   const consumed=!field.dispatchEvent(new ClipboardEvent("paste",{clipboardData,bubbles:true,cancelable:true}))
   return consumed && !field.value
 })()`)
 assert.equal(pasted,true)
 await wait("workspace paired",()=>read(panel,'!document.querySelector("[data-testid=pairing-code-banner]") && !!document.querySelector("textarea")'))
 pass("workspace connects from one paste in the side panel, without copying the extension ID")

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
 const expandCruise=async slot=>{
   const collapsed=()=>read(panel,`!!document.querySelector('${byId(cruise("more"))}')?.closest("details:not([open])")`)
   if(await collapsed()) await visibleControl(cruise("more"))
   await wait("visible cruise "+slot,async()=>!await collapsed() &&
     read(panel,`!!document.querySelector('${byId(cruise("slot-"+slot))}')?.offsetWidth`))
 }
 await visibleControl(cruise("chip"))
 await expandCruise("full")
 for(const slot of ["off","browser","full","full_protocol"]){
   assert(await read(panel,`!!document.querySelector('${byId(cruise("slot-"+slot))}')?.offsetWidth`))
 }
 await visibleControl(cruise("slot-browser"))
 await visibleControl(cruise("sites-only"))
 assert(await read(panel,`document.querySelector('${byId(cruise("arm-confirm"))}').disabled`))
 await visibleControl(cruise("all"))
 assert(await read(panel,`!document.querySelector('${byId(cruise("sites"))}') && !document.querySelector('${byId(cruise("phrase"))}')`))
 assert(await read(panel,`!document.querySelector('${byId(cruise("arm-confirm"))}').disabled`))
 await visibleControl(cruise("arm-confirm"))
 const chipTitle=()=>read(panel,`document.querySelector('${byId(cruise("chip"))}').title`)
 await wait("desktop approval pending",async()=>(await chipTitle()).includes("等待桌面"))
 assert((await chipTitle()).includes("每次确认"))
 rust.stdin.write("grant-fixture-disclosure\n")
 await wait("fixture disclosure grant",()=>records.find(v=>v.action==="grant-fixture-disclosure"))
 rust.stdin.write("approve-cruise\n")
 await wait("desktop grant",async()=>/不限网站.*300 次/.test(await chipTitle()))
 if(await read(panel,`!!document.querySelector('${byId(cruise("menu"))}')?.offsetWidth`))await visibleControl(cruise("chip"))
 const confirmations=()=>read(panel,'window.frameTypes.filter(m=>m[0]==="security.confirmation.request").length')
 const before=await confirmations()
 await click(panel,"#real-composer")
 await send("Input.insertText",{text:"巡航测试"},panel)
 await send("Input.dispatchKeyEvent",{type:"rawKeyDown",key:"Enter",code:"Enter",windowsVirtualKeyCode:13},panel)
 await send("Input.dispatchKeyEvent",{type:"keyUp",key:"Enter",code:"Enter",windowsVirtualKeyCode:13},panel)
 // Even with all supported sites selected, `list_tabs` STILL requires 1 manual confirmation while
 // `get_page_text` on the allowed HTTPS site executes autonomously without a second prompt!
 await wait("list_tabs manual confirmation",async()=>(await confirmations())===before+1)

 const review=await inlineReview(expr=>read(panel,expr),wait,"list_tabs")
 assert(!await findTarget(extBase+"tabs/cockpit.html"), "lookup unexpectedly opened a confirmation window")
 await click(panel,review.selector,true)
 await wait("autonomous page read",async()=>(await pageText(panel)).includes("巡航已读取合成页"))
 assert.deepEqual(cruiseCalls,["list_tabs","get_page_text"])
 assert.equal(await confirmations(),before+1)
 await wait("usage",async()=>(await chipTitle()).includes("299 次"))
 pass("all supported sites without typing a site, confirms list_tabs once and reads the page")

 const openCruise=async()=>{
   if(!await read(panel,`!!document.querySelector('${byId(cruise("menu"))}')?.offsetWidth`))await visibleControl(cruise("chip"))
 }
 await openCruise()
 await visibleControl(cruise("edit-scope"))
 await visibleControl(cruise("sites-only"))
 await visibleControl(cruise("sites"))
 await send("Input.insertText",{text:origin+"/one?a=1 "+origin+"/two"},panel)
 await wait("deduplicated site",()=>read(panel,`Array.from(document.querySelectorAll('button[aria-label^="移除 https://"]')).filter(b=>b.offsetWidth).map(b=>b.ariaLabel).join() === ${JSON.stringify("移除 "+origin)}`))
 await visibleControl(cruise("arm-confirm"))
 await wait("narrowed immediately",async()=>(await pageText(panel)).includes("当前仅限 "+origin) && (await chipTitle()).includes("299 次"))
 await visibleControl(cruise("edit-scope"))
 await visibleControl(cruise("all"))
 await visibleControl(cruise("arm-confirm"))
 await wait("pending wider scope",async()=>(await chipTitle()).includes("等待桌面") && (await pageText(panel)).includes("当前仅限 "+origin))
 await click(panel,"取消申请")
 await wait("unchanged after cancellation",async()=>!(await chipTitle()).includes("等待桌面") && (await pageText(panel)).includes("当前仅限 "+origin))
 await visibleControl(cruise("edit-scope"))
 await visibleControl(cruise("all"))
 await visibleControl(cruise("arm-confirm"))
 await wait("pending again",async()=>(await chipTitle()).includes("等待桌面"))
 rust.stdin.write("deny-cruise\n")
 await wait("unchanged after denial",async()=>(await pageText(panel)).includes("未批准本次申请") && (await pageText(panel)).includes("当前仅限 "+origin) && (await chipTitle()).includes("299 次"))
 pass("changing website scope normalizes pasted URLs, narrows immediately and preserves prior access and remaining count on cancellation and refusal")
 for (const [slot,label] of [["full","交互巡航"],["full_protocol","巡航+协议"]]) {
   await expandCruise(slot)
   await visibleControl(cruise("slot-"+slot))
   await visibleControl(cruise("all"))
   assert(await read(panel,`!document.querySelector('${byId(cruise("sites"))}') && !document.querySelector('${byId(cruise("phrase"))}')`))
   await visibleControl(cruise("arm-confirm"))
   await wait("pending "+slot,async()=>(await chipTitle()).includes("等待桌面批准「"+label+"」"))
   rust.stdin.write("approve-cruise\n")
   await wait("approved "+slot,async()=>(await chipTitle()).startsWith(label+" · 不限网站 · 剩余 300 次"))
 }
 await visibleControl("native-cruise-revoke")
 await wait("downgrade",async()=>(await chipTitle()).includes("每次确认"))
 assert(!await read(panel,`!!document.querySelector('${byId(cruise("menu"))}')?.offsetWidth`))
 pass("both higher tiers accept all supported sites with no typed sites, then revoke from the composer")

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
}
