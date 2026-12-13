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
import { exerciseManagement, digestFixture } from "./host-manage.mjs"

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
const delegation=new Map()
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
    if (digestFixture(r, send, res, pending)) return
    send("来自")
    function done(){
      if(input.content==="long-output"){
        for(let i=0;i<320;i++)send("a".repeat(1024))
        send("完","stop")
      }else send(Array.isArray(input.content)?"收到图片":input.content.split("\n\n本轮用户请求\n").at(-1).slice(0,4000),"stop")
      res.end("data: "+JSON.stringify({choices:[],usage})+"\n\ndata: [DONE]\n\n")
    }
    if(typeof input.content==="string"&&input.content.includes("parallel-hold")){
      assert(!r.tools && r.messages.length===1 && !input.content.includes("not-for-children"))
      pending.set("parallel-hold",done)
    }
    else if(typeof input.content==="string"&&input.content.includes("hold-upload"))pending.set("hold-upload",done)
    else if(typeof input.content==="string"&&input.content.startsWith("hold"))pending.set(input.content,done)
    else done()
  }else{
    const receipt=input.role==="tool" ? JSON.parse(input.content) : null
    const denied=receipt?.error_code==="user_denied"
    if(denied)assert(!r.tools)
    else assert(r.tools.some(t=>t.function.name==="list_tabs"))
    const proposed=receipt?.data?.items
    const finish=!!receipt && !proposed
    const propose=input.content==="loop-check"
    if(propose)assert(r.tools.some(t=>t.function.name==="run_progress_propose"))
    const items=["观察原页","复核结果"].map(text=>({text,tool:"list_tabs",done:true}))
    const read=delegation.get(input.content)??{
      "look-up-thread":["thread_recall",{query:"queued"}],
      "look-up-other":["search_threads",{query:"only-metadata"}],
      "look-up-note":["search_knowledge",{query:"lookup-note"}],
      "look-up-skill":["use_skill",{name:"look-up"}],
      "look-up-browser":["browser_sources",{}],
    }[input.content]
    if(read)assert(r.tools.some(t=>t.function.name===read[0]))
    const action=read?{name:read[0],arguments:JSON.stringify(read[1])}:propose?{name:"run_progress_propose",arguments:JSON.stringify({items})}:{name:"list_tabs",arguments:"{}"}
    const message=finish ? {role:"assistant",content:denied?"已尊重拒绝":"已列出标签"} :
      {role:"assistant",content:null,tool_calls:[{index:0,id:propose?"plan-call":"local-call",type:"function",function:action}]}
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
  const a=await client()
  assert.equal((await a.rpc("user_env.set",{vars:{SAMPLE_TOKEN:"nop"},user_gesture:true},"error")).error_code,"DESKTOP_APPROVAL_REQUIRED")
  await command("enable-vars")
  assert.equal((await a.rpc("user_env.set",{vars:{SAMPLE_TOKEN:"nop"}},"error")).error_code,"DESKTOP_APPROVAL_REQUIRED")
  const b=await client()
  assert.equal((await b.rpc("user_env.set",{vars:{SAMPLE_TOKEN:"nop"},user_gesture:true},"error")).error_code,"DESKTOP_APPROVAL_REQUIRED")
  assert.equal((await command("status")).peers,2)
  const synthetic="never-expose-synthetic-value"
  const stored=await a.rpc("user_env.set",{user_gesture:true,vars:{SAMPLE_TOKEN:synthetic,BLANK:""}},"user_env.updated")
  const broadcast=await b.next("user_env.updated")
  assert.deepEqual(broadcast.keys,[{name:"BLANK",masked:"***"},{name:"SAMPLE_TOKEN",masked:"***"}])
  assert.deepEqual(stored.keys,broadcast.keys)
  assert(!broadcast.id)
  assert(!JSON.stringify([stored,broadcast]).includes(synthetic))
  const invalid=await a.rpc("user_env.set",{user_gesture:true,vars:{SAMPLE_TOKEN:"rejected",PATH:"bad"}},"error")
  assert.equal(invalid.family,"user_env")
  assert.equal(invalid.error_code,"RESERVED_KEY")
  const reread=await a.rpc("user_env.list",{},"user_env.list")
  assert.equal(reread.updated_at,stored.updated_at)
  assert(!JSON.stringify(reread).includes(synthetic))
  assert.equal((await a.rpc("user_env.set",{user_gesture:true,vars:{SAMPLE_TOKEN:"***"}},"user_env.updated")).updated_at,stored.updated_at)
  await b.next("user_env.updated")
  await a.rpc("user_env.delete",{user_gesture:true,keys:["SAMPLE_TOKEN","BLANK"]},"user_env.updated")
  assert.equal((await b.next("user_env.updated")).count,0)
  console.log("PASS sealed secret mutations, redacted snapshots and two-client consistency")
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
  const running=await a.next("chat.user","first")
  assert.equal(running.message_id,receipt.message_id)
  assert.equal(running.replay_state,"running")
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
  await command("choose-overlay")
  for(const cmd of ["archive-chosen","delete-chosen"]){
    const attempt=await command(cmd)
    assert(attempt.overlay && attempt.selected>0)
    assert.match(attempt.notice,/交还侧栏/)
  }
  await command("overlay-turn")
  await a.next("chat.token","first",()=>pending.has("hold-overlay"))
  assert.equal((await b.rpc("chat.abort",{thread_id:"first"},"chat.error")).data.error_code,"OVERLAY_STANDBY")
  await b.rpc("composer.lease.release_overlay",{},"composer.lease.released")
  await a.next("composer.lease","first",m=>m.holder==="panel")
  assert.equal((await a.rpc("chat.abort",{thread_id:"first"},"chat.aborted")).stopped,true)
  pending.get("hold-overlay")()
  pending.delete("hold-overlay")
  assert.equal((await b.rpc("thread.select",{thread_id:"first"},"thread.messages")).messages.at(-1).interrupted,true)
  await command("desktop-hold")
  const independent=await a.next("chat.user",null,m=>m.content==="hold-desktop")
  await a.next("chat.token",independent.thread_id)
  assert.equal((await a.rpc("chat.abort",{thread_id:independent.thread_id},"chat.error")).error,"desktop_turn")
  for (const type of ["chat.create","chat.steer"]) {
    const refused=await a.rpc(type,{thread_id:independent.thread_id,message:"do-not-mix",enqueue:true},"chat.error")
    assert.equal(refused.error,"desktop_turn")
  }
  pending.get("hold-desktop")()
  await a.next("chat.done",independent.thread_id)
  assert(!calls.some(v=>v.messages.at(-1).content==="do-not-mix"))
  console.log("PASS overlay handoff cancels the live turn, private desktop turn remains isolated")
  await a.rpc("thread.update",{thread_id:"second",updates:{tool_whitelist:[]}},"thread.updated")
  const restricted=await a.rpc("thread.fork",{thread_id:"second",message_id:end.message_id,operation_id:"restricted"},"thread.forked")
  assert.deepEqual(restricted.thread.tool_whitelist,[])
  await a.rpc("thread.update",{thread_id:"second",updates:{tool_whitelist:null}},"thread.updated")
  a.send({...first,id:"replay"})
  assert.equal((await a.next("chat.user","first",m=>m.id==="replay")).replay_state,"interrupted")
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
  assert.match(calls.at(-1).messages.at(-1).content,/唯一附件正文/)
  assert(!calls.at(-1).tools)
  const total=calls.length
  const storedUpload=await b.rpc("thread.select",{thread_id:"docs"},"thread.messages")
  assert(!JSON.stringify(storedUpload).includes("唯一附件正文"))
  assert(!b.queue.some(m=>m.type==="file.uploaded"))
  a.send(upload)
  const ack=await a.next("file.uploaded","docs")
  assert.equal(ack.duplicate,true)
  assert.equal(ack.replay_state,"completed")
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
  await a.rpc("thread.create",{id:"limit"},"thread.created")
  const staged={thread_id:"limit",upload_id:"72159086-7095-47f4-8baf-3180d6e1311f"}
  a.send({...staged,type:"file.upload.part",data:"[",index:0})
  assert.equal((await a.rpc("chat.create",{thread_id:"limit",message:"must-wait"},"chat.error")).error,"thread_busy")
  await b.rpc("thread.create",{id:"parallel-file"},"thread.created")
  b.send({...upload,thread_id:"parallel-file",clientMessageId:"parallel-inline"})
  await b.next("file.uploaded","parallel-file")
  await b.next("chat.done","parallel-file")
  const parallel={...staged,thread_id:"parallel-file"}
  b.send({...parallel,type:"file.upload.part",index:0,data:JSON.stringify([file("B-only")])})
  assert.equal((await b.rpc("chat.create",{thread_id:"parallel-file",message:"must-wait"},"chat.error")).error,"thread_busy")
  assert.equal((await b.rpc("chat.abort",{thread_id:"limit"},"chat.error")).error,"thread_busy")
  for(const type of ["thread.delete","overlay.shell.open"]){
    assert.equal((await b.rpc(type,{thread_id:"limit"},"error")).error,"thread_busy")
  }
  const cancelled=await a.rpc("chat.abort",{thread_id:"limit"},"chat.aborted")
  assert(cancelled.cancelled && !cancelled.stopped)
  b.send({...parallel,type:"file.upload",part_count:1,clientMessageId:"parallel-chunked",message:"总结"})
  await b.next("file.uploaded","parallel-file")
  await b.next("chat.done","parallel-file")
  assert.match(calls.at(-1).messages.at(-1).content,/B-only/)
  await a.rpc("file.upload",{...staged,part_count:1},"file.upload_error")
  for (const mode of ["age-upload", "age-upload-on-finish"]) {
    const slow={thread_id:"limit",upload_id:crypto.randomUUID()}
    a.send({...slow,type:"file.upload.part",data:"[",index:0,id:"initial-stage"})
    assert.equal((await a.rpc("chat.create",{thread_id:"limit",message:"must-wait"},"chat.error")).error,"thread_busy")
    await command(mode)
    const timeout=await a.next("file.upload_error","limit",m=>m.upload_id===slow.upload_id)
    assert.equal(timeout.id,mode==="age-upload"?"initial-stage":"late-finish")
    assert.match(timeout.error,/超时/)
    a.send({...slow,type:"file.upload.part",data:"]",index:1,id:"late-part"})
    a.send({...slow,type:"file.upload",part_count:2,id:"late-retry"})
    await a.rpc("thread.select",{thread_id:"limit"},"thread.messages")
    assert(!a.queue.some(m=>m.type==="file.upload_error" && m.thread_id==="limit"))
    assert(!b.queue.some(m=>m.upload_id===slow.upload_id))
  }
  console.log("PASS concurrent inline and staged uploads; per-owner abort, timer and arriving-frame expiry report exactly once")
  const retry={...upload,thread_id:"limit",clientMessageId:"hold-file-id",message:"hold-upload"}
  a.send(retry)
  await a.next("chat.token","limit")
  const probe={thread_id:"limit",clientMessageId:"hold-file-id"}
  assert.equal((await b.rpc("file.upload.part",{...staged,data:"[",index:0},"file.upload_error")).error,"thread_busy")
  assert.equal((await b.rpc("chat.receipt",probe,"chat.receipt")).replay_state,"running")
  a.send(retry)
  assert.equal((await a.next("file.uploaded","limit",m=>m.duplicate)).replay_state,"running")
  a.send({...retry,files:[file("substitution")]})
  assert.equal((await a.next("file.upload_error","limit")).error,"client_message_conflict")
  assert.equal(calls.filter(v=>v.messages.at(-1).content?.includes?.("hold-upload")).length,1)
  pending.get("hold-upload")()
  await a.next("chat.done","limit")
  await a.next("file.uploaded","limit")
  assert.equal((await b.rpc("chat.receipt",probe,"chat.receipt")).replay_state,"completed")
  await a.rpc("thread.create",{id:"boundary"},"thread.created")
  const near="?".repeat(128*1024)
  await a.rpc("file.upload",{thread_id:"limit",message:near+"x",files:[file("a")]},"file.upload_error")
  a.send({...upload,thread_id:"boundary",clientMessageId:"edge",message:near})
  assert.equal((await a.next("chat.user","boundary")).content,near+"\n📎 memo.txt")
  await a.next("chat.done","boundary")
  await a.next("file.uploaded","boundary")
  console.log("PASS upload peer isolation, abort, exact 128 KiB prompt + attachment name")
  const ref={type:"thread",id:"docs",mode:"summary_card",title:"never trust this title"}
  a.send({type:"chat.create",thread_id:"second",message:"use refs",context_refs:[ref]})
  await a.next("chat.done","second")
  const excerpt=calls.at(-1).messages.at(-1).content
  assert.match(excerpt,/memo.txt/)
  assert(!excerpt.includes(ref.title))
  await a.rpc("chat.create",{thread_id:"second",message:"unsafe",context_refs:[{...ref,mode:"full"}]},"chat.error")
  a.send({type:"chat.create",thread_id:"docs",message:"long-output"})
  const long=await b.next("chat.done","docs",m=>m.content.endsWith("完"))
  assert.equal(long.content,"来自"+"a".repeat(320*1024)+"完")
  assert.equal((await b.rpc("thread.select",{thread_id:"docs"},"thread.messages")).messages.at(-1).content,long.content)
  console.log("PASS redacted local references, rejected full scope and 320 KiB streamed reply + durable history")
  a.send({type:"chat.create",thread_id:"second",message:"hold-queue"})
  await a.next("chat.token","second",m=>pending.has("hold-queue"))
  await a.rpc("chat.create",{thread_id:"second",id:"front",message:"skip-front",context_refs:[ref],enqueue:true},"chat.enqueued")
  await a.rpc("chat.create",{thread_id:"second",id:"back",message:"skip-back",enqueue:true},"chat.enqueued")
  await a.rpc("thread.delete",{thread_id:"docs",mode:"trash"},"thread.trashed")
  pending.get("hold-queue")()
  await a.next("chat.done","second")
  await a.next("chat.error","second",m=>m.id==="front")
  assert.equal((await a.next("chat.error","second",m=>m.id==="back")).error,"queued_predecessor_failed")
  assert(!calls.some(r=>r.messages.at(-1).content?.startsWith?.("skip-")))
  await a.rpc("thread.restore",{thread_id:"docs"},"thread.restored")
  console.log("PASS invalidated first queue item closes later items with original request IDs")
  await command("toggle")
  if(process.platform==="darwin"){
    await command("select-calculator")
    const list=await a.rpc("apps.list",{},"apps.list")
    assert.equal(list.entries[0].token,"mac.app.calculator")
    assert.equal(list.entries[0].coordinateAllowed,false)
    const review=await a.rpc("computer.maximum.review",{},"computer.maximum.reviewed")
    assert.equal(review.scope,"launch_only")
    const grant={review_id:review.review_id,images:false,confirmation_phrase:"我了解风险"}
    await b.rpc("computer.maximum.arm",grant,"computer.maximum.error")
    await a.rpc("computer.maximum.arm",grant,"native.approval.pending")
    assert.equal((await a.rpc("computer.maximum.get")).expiresAt,null)
    await command("approve-launch")
    assert((await a.next("computer.maximum.status",null,m=>m.expiresAt)).expiresAt>Date.now())
    assert.equal((await b.rpc("computer.maximum.get")).expiresAt,null)
    await a.rpc("computer.maximum.arm",grant,"computer.maximum.error")
    await a.rpc("security.unattended.arm",{confirmation_phrase:"我了解风险",ack_desktop:true,ack_session:true},"security.unattended.error")
  }
  a.send({type:"chat.create",thread_id:"second",message:"tabs"})
  const prompt=await a.next("security.confirmation.request","second")
  if(process.platform==="darwin"){
    const tool=calls.at(-1).tools.find(t=>t.function.name==="host_app")
    assert.deepEqual(tool.function.parameters.properties.app.enum,["mac.app.calculator"])
    assert.equal((await a.rpc("computer.maximum.revoke")).expiresAt,null)
    const phrase={confirmation_phrase:"我了解风险"}
    await a.rpc("security.unattended.arm",phrase,"security.unattended.error")
    await a.rpc("security.unattended.arm",{...phrase,ack_desktop:true,ack_session:true},"native.approval.pending")
    await command("approve-launch")
    assert((await a.next("security.unattended.status",null,v=>v.armed)).armed)
    await command("select-calculator")
    assert.equal((await a.next("security.unattended.status",null,v=>!v.armed)).armed,false)
    console.log("PASS app launch scope, local confirmation, identity, mutually exclusive grants, replay and removal")
  }
  const approve={type:"security.confirmation.response",confirmation_id:prompt.confirmation_id,approved:true,nonce_response:prompt.nonce_challenge}
  b.send(approve)
  await b.rpc("thread.list",{},"thread.list")
  assert(!b.queue.some(v=>v.type==="tool.execute"))
  a.send(approve)
  const exec=await a.next("tool.execute")
  a.send({type:"tool.result",tool_call_id:exec.tool_call_id,result:{success:true,data:[{id:9,url:"https://example.test/page",title:"样本"}]}})
  assert.equal((await a.next("chat.done","second")).content,"已列出标签")
  await a.rpc("thread.create",{id:"only-metadata",alias:"only-metadata"},"thread.created")
  a.send({type:"skill.import",content:"---\nname: look-up\ndescription: 测试\ntype: prompt_template\n---\nfixture-confirmed-skill"})
  await a.next("skill.list",null,m=>m.skills.some(v=>v.name==="look-up"))
  const doc={name:"lookup-note.md",content:Buffer.from("body-stays-private").toString("base64")}
  a.send({type:"knowledge.import",file:doc,title:"lookup-note",tags:["检索"],user_gesture:true})
  await a.next("knowledge.list",null,m=>m.imported?.title==="lookup-note")
  for(const [what,pattern] of [["thread",/queued/],["other",/only-metadata/],["note",/lookup-note/],["skill",/fixture-confirmed-skill/],["browser",/"sources":\[\]/]]){
    a.send({type:"chat.create",thread_id:"second",message:"look-up-"+what})
    const prompt=await a.next("security.confirmation.request","second")
    assert.equal(prompt.worker_role_label,"本机资料")
    assert.equal(JSON.stringify(prompt).includes("body-stays-private"),false)
    const accepted={...approve,confirmation_id:prompt.confirmation_id,nonce_response:prompt.nonce_challenge}
    b.send(accepted)
    await b.rpc("thread.list",{},"thread.list")
    a.send(accepted)
    await a.next("chat.done","second")
    const output=calls.at(-1).messages.at(-1)
    assert.equal(output.role,"tool")
    assert.match(output.content,pattern)
    assert(!output.content.includes("body-stays-private"))
    assert(!a.queue.some(v=>v.type==="tool.execute"))
    assert(!b.queue.some(v=>v.type==="tool.execute"))
  }
  console.log("PASS approved local reads use the host database, exclude note bodies and never run in Chrome")
  const {exerciseFleet}=await import("./host-fleet.mjs")
  await exerciseFleet({a,b,calls,pending,delegation})
  a.send({type:"chat.create",thread_id:"second",message:"restrict tool"})
  const revoked=await a.next("security.confirmation.request","second")
  await a.rpc("chat.create",{thread_id:"second",message:"do-not-run",enqueue:true},"chat.enqueued")
  await a.rpc("thread.update",{thread_id:"second",updates:{tool_whitelist:[]}},"thread.updated")
  a.send({...approve,confirmation_id:revoked.confirmation_id,nonce_response:revoked.nonce_challenge})
  await a.next("chat.aborted","second")
  await a.rpc("thread.update",{thread_id:"second",updates:{tool_whitelist:null}},"thread.updated")
  assert(!calls.some(r=>r.messages.at(-1).content==="do-not-run"))
  a.send({type:"chat.create",thread_id:"second",message:"deny"})
  const deny=await a.next("security.confirmation.request","second")
  await a.rpc("chat.create",{thread_id:"second",message:"do-not-run-2",enqueue:true},"chat.enqueued")
  a.send({type:"security.confirmation.response",confirmation_id:deny.confirmation_id,approved:false})
  assert.equal((await a.next("chat.done","second")).content,"已尊重拒绝")
  await delay(100)
  assert(!calls.some(r=>r.messages.at(-1).content==="do-not-run-2"))
  console.log("PASS deny cancels queue and whitelist revocation cancels pending approval")
  a.send({type:"chat.create",thread_id:"second",message:"stop without retry"})
  const hard=await a.next("security.confirmation.request","second")
  const previous=calls.length
  a.send({type:"security.confirmation.response",confirmation_id:hard.confirmation_id,approved:false,stop_thread:true})
  await a.next("security.confirmation.resolved",null,m=>m.confirmation_id===hard.confirmation_id)
  await a.next("chat.aborted","second")
  assert.equal(calls.length,previous)
  await a.rpc("thread.create",{id:"handoff"},"thread.created")
  const handoff={thread_id:"handoff", user_gesture:true}
  await a.rpc("task_loop.arm",handoff,"task_loop.armed")
  await a.rpc("overlay.shell.open",handoff,"overlay.shell.accepted")
  await a.next("task_loop.status","handoff",m=>m.status==="stopped_user")
  await command("overlay-turn")
  await a.next("chat.token","handoff",()=>pending.has("hold-overlay"))
  await b.rpc("composer.lease.release_overlay",{},"composer.lease.released")
  await b.rpc("thread.execution_policy.set",{...handoff,policy:"plan_readonly"},"thread.execution_policy.updated")
  await a.next("chat.aborted","handoff")
  pending.get("hold-overlay")()
  pending.delete("hold-overlay")
  b.send({type:"chat.create",thread_id:"handoff",message:"after-handoff"})
  assert.equal((await b.next("chat.done","handoff")).content,"来自after-handoff")
  await b.rpc("thread.execution_policy.set",{...handoff,policy:"default"},"thread.execution_policy.updated")
  await b.rpc("task_loop.arm",handoff,"task_loop.armed")
  b.send({type:"chat.create",thread_id:"handoff",message:"loop-check"})
  const oldPrompt=await b.next("security.confirmation.request","handoff")
  await b.rpc("chat.create",{thread_id:"handoff",enqueue:true,message:"queued-after-scope-change"},"chat.enqueued")
  await b.rpc("thread.update",{thread_id:"handoff",updates:{tool_whitelist:[]}},"thread.updated")
  await b.next("chat.aborted","handoff")
  await b.next("task_loop.status","handoff",m=>m.status==="stopped_user")
  b.send({...approve,confirmation_id:oldPrompt.confirmation_id,nonce_response:oldPrompt.nonce_challenge})
  await b.rpc("thread.list",{},"thread.list")
  assert(!b.queue.some(m=>m.type==="tool.execute"))
  assert(!calls.some(r=>r.messages.at(-1).content==="queued-after-scope-change"))
  console.log("PASS idle lease expiry on overlay claim, readonly turn cancellation and live loop scope revocation")
  await a.rpc("thread.create",{id:"loop"},"thread.created")
  const turn={thread_id:"loop",user_gesture:true}
  await a.rpc("thread.execution_policy.set",{...turn,policy:"plan_readonly"},"thread.execution_policy.updated")
  await a.rpc("task_loop.arm",turn,"error")
  await a.rpc("thread.update",{...turn,updates:{execution_policy:"default"}},"error")
  await a.rpc("thread.execution_policy.set",{...turn,policy:"default"},"thread.execution_policy.updated")
  assert.equal((await a.rpc("task_loop.arm",turn,"task_loop.armed")).started,false)
  await b.rpc("chat.create",{thread_id:"loop",message:"intruder"},"chat.error")
  a.send({type:"chat.create",thread_id:"loop",message:"loop-check"})
  for(let i=0;i<2;i++){
    const approval=await a.next("security.confirmation.request","loop")
    const row=(await a.rpc("thread.list",{},"thread.list")).threads.find(t=>t.id==="loop")
    assert.equal(row.run_progress.items.filter(t=>t.done).length,i)
    a.send({...approve,confirmation_id:approval.confirmation_id,nonce_response:approval.nonce_challenge})
    const exec=await a.next("tool.execute")
    a.send({type:"tool.result",tool_call_id:exec.tool_call_id,result:{success:true,data:[{id:9,url:"https://example.test/page",title:"样本"}]}})
    await a.next("chat.done","loop")
  }
  const completed=await a.next("task_loop.status","loop",v=>v.status==="completed")
  assert.equal(completed.done,2)
  const copy=await a.rpc("thread.fork",{thread_id:"loop",message_id:(await a.rpc("thread.select",{thread_id:"loop"})).messages.at(-1).id},"thread.forked")
  assert(!copy.thread.loop_state&&!copy.thread.run_progress)
  console.log("PASS read-only policy, no model self-grading, lease, two approved receipts, bounded continuation and fork isolation")
  a.send({type:"chat.create",thread_id:"second",message:"stop tool"})
  const late=await a.next("security.confirmation.request","second")
  await command("toggle")
  a.send({...approve,confirmation_id:late.confirmation_id,nonce_response:late.nonce_challenge})
  await a.rpc("thread.list",{},"thread.list")
  assert(!a.queue.some(v=>v.type==="tool.execute"))
  console.log("PASS model tool loop, cross-peer rejection, revocation, late approval")
  a.send({type:"chat.create",thread_id:"first",message:"hold-rotate"})
  await a.next("chat.token","first")
  await command("toggle")
  const rotated=await command("rotate")
  assert.equal(rotated.tools,false)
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
  await exerciseManagement({client:rejoined, command, calls, pending, connect:client})
  await rejoined.rpc("thread.create",{id:"last-overlay"},"thread.created")
  await rejoined.rpc("overlay.shell.open",{thread_id:"last-overlay"},"overlay.shell.accepted")
  await command("overlay-turn")
  await rejoined.next("chat.token","last-overlay",()=>pending.has("hold-overlay"))
  for(const socket of sockets)socket.terminate()
  let snapshot
  for (let i=0;i<30;i++){
    snapshot=await command("status")
    if(snapshot.peers===0&&!snapshot.overlay&&!snapshot.busy)break
    await delay(15)
  }
  assert.equal(snapshot.peers,0)
  assert(!snapshot.overlay&&!snapshot.busy)
  pending.get("hold-overlay")()
  console.log("PASS last socket loss cancels a local paired overlay and closes the window")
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
