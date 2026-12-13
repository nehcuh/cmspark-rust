// Full Rust GPUI + SQLite + extension WSClient. No normal user profile or cloud provider.
import assert from "node:assert/strict"
import { createServer } from "node:http"
import { spawn, execFileSync } from "node:child_process"
import { once } from "node:events"
import { createRequire } from "node:module"
import { mkdtempSync, realpathSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { createInterface } from "node:readline"
import { setTimeout as delay } from "node:timers/promises"

const here = fileURLToPath(import.meta.url), desktop = resolve(here, "../..")
const repo = resolve(desktop, "../..")
const req = createRequire(join(repo, "companion/package.json"))
const ID = "abcdefghijklmnopabcdefghijklmnop"
const bin = process.argv[2] ? resolve(process.argv[2]) : execFileSync("cargo",
  ["test","--locked","--features","standalone","--bin","cmspark-native","--no-run","--message-format=json-render-diagnostics"],
  {cwd:desktop,encoding:"utf8",maxBuffer:32<<20,stdio:["ignore","pipe","inherit"]})
  .trim().split("\n").map(JSON.parse).find(v=>v.executable && v.profile.test && v.target.name==="cmspark-native").executable
const dir = realpathSync(mkdtempSync(join(tmpdir(),"native-session-")))
const sockets = []
const messages = []
const calls = []
const pending = new Map()
let key
const usage = {prompt_tokens:100,prompt_tokens_details:{cached_tokens:80}}
const model = createServer(async(req,res)=>{
  let body = ""
  for await (const chunk of req) body+=chunk
  const r=JSON.parse(body), input=r.messages.at(-1)
  assert.equal(req.url,"/v1/chat/completions")
  calls.push(r)
  if(r.stream){
    res.writeHead(200,{"Content-Type":"text/event-stream"})
    const send = (content,finish_reason=null) => res.write("data: "+JSON.stringify({choices:[{delta:{content},finish_reason}]})+"\n\n")
    send("来自")
    function done(){
      if(input.content==="long-output"){
        for(let i=0;i<320;i++)send("a".repeat(1024))
        send("完","stop")
      }else send(Array.isArray(input.content)?"收到图片":input.content,"stop")
      res.end("data: "+JSON.stringify({choices:[],usage})+"\n\ndata: [DONE]\n\n")
    }
    if(typeof input.content==="string"&&input.content.startsWith("hold"))pending.set(input.content,done)
    else done()
  }else{
    assert(r.tools.some(t=>t.function.name==="list_tabs"))
    const finish=input.role==="tool"
    if(finish)assert.equal(JSON.parse(input.content).success,true)
    const message=finish ? {role:"assistant",content:"已列出标签"} :
      {role:"assistant",content:null,tool_calls:[{id:"local-call",type:"function",function:{name:"list_tabs",arguments:"{}"}}]}
    res.writeHead(200,{"Content-Type":"application/json"})
    res.end(JSON.stringify({choices:[{index:0,message,finish_reason:finish?"stop":"tool_calls"}],usage}))
  }
})
model.listen(0,"127.0.0.1")
await once(model,"listening")
const env = {PATH:process.env.PATH, SystemRoot:process.env.SystemRoot,HOME:dir,TMPDIR:dir,TEMP:dir,TMP:dir,
  USERPROFILE:dir,LOCALAPPDATA:dir,APPDATA:dir,XDG_DATA_HOME:dir,CMSPARK_DATA_DIR:dir,
  CMSPARK_HOST_FIXTURE:"isolated",CMSPARK_HOST_EXTENSION:ID,CMSPARK_HOST_MODEL:"http://127.0.0.1:"+model.address().port+"/v1"}
const child=spawn(bin,["--exact","host::tests::paired_workspace","--ignored","--nocapture"],{env,cwd:dir,stdio:["pipe","pipe","inherit"]})
const exit=once(child,"exit")
createInterface({input:child.stdout}).on("line",line=>{
  if(line.startsWith("NATIVE "))messages.push(JSON.parse(line.slice(7)))
})
async function take(queue,predicate,name){
  for(let i=0;i<600;i++){
    const n=queue.findIndex(predicate)
    if(n>=0)return queue.splice(n,1)[0]
    if(child.exitCode!=null)throw Error("fixture exited early: "+child.exitCode)
    await delay(10)
  }
  throw Error("Timeout "+name+" (received "+queue.slice(-8).map(v=>[v.type,v.error,v.thread_id].join("/")).join(",")+")")
}
async function command(action){
  child.stdin.write(action+"\n")
  return take(messages,m=>m.action===action,action)
}
try{
  key=(await take(messages,m=>m.key,"service")).key
  const {WebSocket}=req("ws")
  const {WSClient}=req("tsx/cjs/api").require(join(repo,"chrome-extension/src/background/ws-client.ts"),here)
  globalThis.chrome={runtime:{id:ID},alarms:{create(){},clear(){}},storage:{local:{get(_,cb){cb({wsSharedSecret:key})}}}}
  globalThis.WebSocket=class extends WebSocket{
    constructor(url){
      assert.equal(new URL(url).hostname,"127.0.0.1")
      assert.equal(new URL(url).port,key.split(".").at(-1))
      super(url,{origin:"chrome-extension://"+ID})
      sockets.push(this)
    }
  }
  let seq=0
  async function client(){
    const queue=[]
    const c=new WSClient({url:"ws://127.0.0.1:23401",onMessage:m=>queue.push(m),onStateChange(){}})
    const send=m=>assert(c.send(m))
    const next=(type,id,filter=()=>true)=>take(queue,m=>m.type===type&&(!id||m.thread_id===id)&&filter(m),type+" "+id)
    const rpc=async(type,data={},expected)=>{
      const id=data.id??("test-"+(++seq))
      send({type,...data,id})
      const reply=await take(queue,m=>m.id===id,type)
      if(expected)assert.equal(reply.type,expected,JSON.stringify(reply).slice(0,240))
      return reply
    }
    await c.connectStored()
    await next("connected")
    return {queue,c,send,next,rpc}
  }
  const a=await client(), b=await client()
  assert.equal((await command("status")).peers,2)
  const cfg=await a.rpc("config.get",{},"config.updated")
  assert(cfg.config_revision)
  for(const id of ["first","second"])await a.rpc("thread.create",{id,alias:id},"thread.created")
  assert.equal((await b.rpc("thread.list",{},"thread.list")).threads.length,2)
  const first={type:"chat.create",thread_id:"first",message:"hold-first",clientMessageId:"one"}
  a.send(first)
  const receipt=await b.next("chat.user","first")
  assert.equal(receipt.client_message_id,"one")
  await a.next("chat.token","first")
  a.send(first)
  await a.next("chat.user","first")
  assert.equal((await a.next("chat.user","first")).message_id,receipt.message_id)
  assert.equal(calls.length,1)
  assert.equal((await b.rpc("thread.select",{thread_id:"first"},"thread.messages")).run_status,"llm")
  b.send({type:"chat.create",thread_id:"second",message:"hold-second",clientMessageId:"two"})
  await b.next("chat.token","second")
  await b.rpc("chat.create",{thread_id:"second",message:"queued",clientMessageId:"three",enqueue:true},"chat.enqueued")
  assert.equal((await a.rpc("chat.abort",{thread_id:"first"},"chat.aborted")).stopped,true)
  const abort=await b.next("chat.aborted","first")
  assert.equal(abort.stopped,true)
  assert(!abort.id)
  pending.get("hold-first")()
  pending.get("hold-second")()
  assert.equal((await a.next("chat.done","second")).content,"来自hold-second")
  const end=await a.next("chat.done","second")
  assert.equal(end.content,"来自queued")
  assert(!a.queue.some(m=>m.type==="chat.done"&&m.thread_id==="first"))
  const history=await a.rpc("thread.select",{thread_id:"second"},"thread.messages")
  assert.equal(history.messages.length,4)
  assert.equal(history.messages.at(-1).id,end.message_id)
  assert.equal((await command("status")).cache_known,2)
  await command("desktop")
  assert.equal((await a.next("chat.done")).content,"来自desktop")
  const fork=await a.rpc("thread.fork",{thread_id:"second",message_id:end.message_id,operation_id:"retry"},"thread.forked")
  assert.equal(fork.messages.length,4)
  await b.rpc("thread.delete",{thread_id:fork.thread.id,mode:"trash"},"thread.trashed")
  assert.equal((await b.rpc("thread.list",{only_trashed:true},"thread.list")).trash_count,1)
  await a.rpc("thread.restore",{thread_id:fork.thread.id},"thread.restored")
  console.log("PASS concurrent turns, journal, duplicate ACK, abort, queue, desktop, fork, trash and restore")
  assert.equal((await b.c.requestCockpitIdle()).state,"IDLE")
  await a.rpc("overlay.shell.open",{thread_id:"first"},"overlay.shell.accepted")
  await b.next("composer.lease","first",m=>m.holder==="overlay")
  assert.equal((await b.rpc("chat.abort",{thread_id:"first"},"chat.error")).data.error_code,"OVERLAY_STANDBY")
  await b.rpc("composer.lease.release_overlay",{},"composer.lease.released")
  await a.next("composer.lease","first",m=>m.holder==="panel")
  await a.rpc("thread.update",{thread_id:"second",updates:{tool_whitelist:[]}},"thread.updated")
  const restricted=await a.rpc("thread.fork",{thread_id:"second",message_id:end.message_id,operation_id:"restricted"},"thread.forked")
  assert.deepEqual(restricted.thread.tool_whitelist,[])
  await a.rpc("thread.update",{thread_id:"second",updates:{tool_whitelist:null}},"thread.updated")
  a.send({...first,id:"replay"})
  await a.next("chat.user","first",m=>m.id==="replay")
  assert.equal((await a.next("thread.messages","first",m=>m.run_status==="idle")).messages.at(-1).interrupted,true)
  assert.equal(calls.filter(r=>r.messages.at(-1).content==="hold-first").length,1)
  console.log("PASS native overlay lease, panel revocation, restricted fork and interrupted replay")
  await a.rpc("mcp.set_selection",{thread_id:"second",mcp_selection_mode:"manual",active_mcp_server_ids:[]},"mcp.selection_updated")
  await a.rpc("thread.create",{id:"docs"},"thread.created")
  const file=content=>({type:"text/plain",name:"memo.txt",content:Buffer.from(content).toString("base64")})
  const upload={type:"file.upload",thread_id:"docs",message:"总结",files:[file("唯一附件正文")],clientMessageId:"att"}
  a.send(upload)
  assert.equal((await a.next("chat.user","docs")).content,"总结\n📎 memo.txt")
  assert.equal((await a.next("chat.done","docs")).content,"来自总结\n📎 memo.txt")
  assert.deepEqual((await a.next("file.uploaded","docs")).files,["memo.txt"])
  assert.match(calls.at(-1).messages.at(-2).content,/唯一附件正文/)
  assert(!calls.at(-1).tools)
  const total=calls.length
  const storedUpload=await b.rpc("thread.select",{thread_id:"docs"},"thread.messages")
  assert(!JSON.stringify(storedUpload).includes("唯一附件正文"))
  assert(!b.queue.some(m=>m.type==="file.uploaded"))
  a.send(upload)
  assert.equal((await a.next("file.uploaded","docs")).duplicate,true)
  a.send({...upload,files:[file("替换")]})
  assert.equal((await a.next("file.upload_error","docs")).error,"client_message_conflict")
  a.send({...upload,files:[{...file("err"),name:"../bad.txt"}]})
  await a.next("file.upload_error","docs")
  await a.rpc("chat.regenerate",{thread_id:"docs",message_id:storedUpload.messages[1].id},"chat.error")
  assert.equal(calls.length,total)
  const png="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
  a.send({...upload,clientMessageId:"pic",files:[{name:"dot.png",type:"image/png",content:png}]})
  assert.equal((await a.next("chat.done","docs" )).content,"来自收到图片")
  const vision=calls.at(-1)
  assert.match(vision.messages.at(-1).content[1].image_url.url,/^data:image\/(png|jpeg);base64,/)
  assert(!JSON.stringify(vision).includes("唯一附件正文"))
  assert(!JSON.stringify(await b.rpc("thread.select",{thread_id:"docs"},"thread.messages")).includes("base64"))
  console.log("PASS attachments, no raw replay, digest conflict, transient content, image payload and no tool use")
  const ref={type:"thread",id:"docs",mode:"summary_card",title:"never trust this title"}
  a.send({type:"chat.create",thread_id:"second",message:"use refs",context_refs:[ref]})
  await a.next("chat.done","second")
  const excerpt=calls.at(-1).messages.at(-2).content
  assert.match(excerpt,/memo.txt/)
  assert(!excerpt.includes(ref.title))
  await a.rpc("chat.create",{thread_id:"second",message:"unsafe",context_refs:[{...ref,mode:"full"}]},"chat.error")
  a.send({type:"chat.create",thread_id:"docs",message:"long-output"})
  const long=await b.next("chat.done","docs",m=>m.content.endsWith("完"))
  assert.equal(long.content,"来自"+"a".repeat(320*1024)+"完")
  assert.equal((await b.rpc("thread.select",{thread_id:"docs"},"thread.messages")).messages.at(-1).content,long.content)
  console.log("PASS redacted local references, rejected full scope and 320 KiB streamed reply + durable history")
  await command("toggle")
  a.send({type:"chat.create",thread_id:"second",message:"tabs"})
  const prompt=await a.next("security.confirmation.request","second")
  const approve={type:"security.confirmation.response",confirmation_id:prompt.confirmation_id,approved:true,nonce_response:prompt.nonce_challenge}
  b.send(approve)
  await b.rpc("thread.list",{},"thread.list")
  assert(!b.queue.some(v=>v.type==="tool.execute"))
  a.send(approve)
  const exec=await a.next("tool.execute")
  a.send({type:"tool.result",tool_call_id:exec.tool_call_id,result:{success:true,data:[{id:9,url:"https://example.test/page",title:"样本"}]}})
  assert.equal((await a.next("chat.done","second")).content,"已列出标签")
  a.send({type:"chat.create",thread_id:"second",message:"restrict tool"})
  const revoked=await a.next("security.confirmation.request","second")
  await a.rpc("chat.create",{thread_id:"second",message:"do-not-run",enqueue:true},"chat.enqueued")
  await a.rpc("thread.update",{thread_id:"second",updates:{tool_whitelist:[]}},"thread.updated")
  a.send({...approve,confirmation_id:revoked.confirmation_id,nonce_response:revoked.nonce_challenge})
  await a.next("chat.error","second")
  await a.rpc("thread.update",{thread_id:"second",updates:{tool_whitelist:null}},"thread.updated")
  assert(!calls.some(r=>r.messages.at(-1).content==="do-not-run"))
  a.send({type:"chat.create",thread_id:"second",message:"deny"})
  const deny=await a.next("security.confirmation.request","second")
  await a.rpc("chat.create",{thread_id:"second",message:"do-not-run-2",enqueue:true},"chat.enqueued")
  a.send({type:"security.confirmation.response",confirmation_id:deny.confirmation_id,approved:false})
  await a.next("chat.error","second")
  await delay(100)
  assert(!calls.some(r=>r.messages.at(-1).content==="do-not-run-2"))
  console.log("PASS deny cancels queue and whitelist revocation cancels pending approval")
  a.send({type:"chat.create",thread_id:"second",message:"stop tool"})
  const late=await a.next("security.confirmation.request","second")
  await command("toggle")
  a.send({...approve,confirmation_id:late.confirmation_id,nonce_response:late.nonce_challenge})
  await a.rpc("thread.list",{},"thread.list")
  assert(!a.queue.some(v=>v.type==="tool.execute"))
  console.log("PASS model tool loop, cross-peer rejection, revocation, late approval")
  a.send({type:"chat.create",thread_id:"first",message:"hold-rotate"})
  await a.next("chat.token","first")
  const rotated=await command("rotate")
  assert.notEqual(rotated.key,key)
  assert.equal(rotated.busy,false)
  assert.equal(rotated.peers,0)
  key=rotated.key
  pending.get("hold-rotate")()
  const rejoined=await client()
  const saved=await rejoined.rpc("thread.select",{thread_id:"first"},"thread.messages")
  assert.equal(saved.run_status,"idle")
  assert.equal(saved.messages.at(-1).interrupted,true)
  assert.equal(saved.messages.at(-1).content,"来自")
  console.log("PASS credential rotation, late data rejection, reconnect and history")
  child.stdin.end("quit\n")
  assert.equal((await exit)[0],0)
}finally{
  for(const s of sockets)s.terminate()
  if(child.exitCode==null&&child.signalCode==null)child.kill()
  await exit
  model.closeAllConnections()
  model.close()
  rmSync(dir,{recursive:true,force:true})
}
