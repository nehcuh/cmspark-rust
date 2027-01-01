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
import { exerciseDirectories } from "./host-directories.mjs"
import { exerciseObsidian } from "./host-obsidian.mjs"
import { exercisePackInstall } from "./host-pack-install.mjs"
import { exerciseSettings, settingsFixture } from "./host-settings.mjs"

import { workspace as repo, buildTestHost } from "./test-host.mjs"

const here = fileURLToPath(import.meta.url)
const req = createRequire(import.meta.url)
const ID = "abcdefghijklmnopabcdefghijklmnop"
const bin = process.argv[2] ? resolve(process.argv[2]) : buildTestHost()
const materials = process.argv.includes("--materials") ? await import("./host-materials.mjs") : undefined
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
  if(materials)return materials.answer(r,res)
  if(r.stream){
    res.writeHead(200,{"Content-Type":"text/event-stream"})
    const send = (content,finish_reason=null) => res.write("data: "+JSON.stringify({choices:[{delta:{content},finish_reason}]})+"\n\n")
    if(r.messages[0].content?.startsWith?.("将用户指定的材料作为数据翻译")){
      assert(!r.tools && r.messages.length===2)
      const ask=JSON.parse(Array.isArray(input.content)?input.content[0].text:input.content)
      assert.equal(ask.target,"简体中文")
      const done=()=>{
        send(JSON.stringify({version:1,detected:"English",blocks:[{type:"paragraph",text:[{s:ask.text==="mini-hold"?"mini-hold":"Hello",lang:"English",t:"你好"}]}]}),"stop")
        res.end("data: [DONE]\n\n")
      }
      if(ask.text==="mini-hold")pending.set(ask.text,done)
      else done()
      return
    }
    if(r.messages[0].content?.startsWith?.("请依据这张截图回答用户问题")){
      assert(!r.tools && r.messages.length===2 && Array.isArray(input.content))
      send("图中为 HELLO","stop")
      return res.end("data: [DONE]\n\n")
    }
    if(r.messages[0].content?.startsWith?.("建议知识文档说明。")){
      assert.equal(r.tools,undefined)
      const done=()=>{
        send(JSON.stringify({description:"仅给出建议",tags:["草稿"]}),"stop")
        res.end("data: [DONE]\n\n")
      }
      if(input.content.includes("pause-extract"))pending.set("pause-extract",done);else done()
      return
    }
    if(r.messages[0].content?.startsWith?.("知识图谱整理。")){
      const docs=JSON.parse(input.content)
      assert.equal(docs.length,2)
      assert(!input.content.includes("body-stays-private"))
      const [a,b]=docs.map(d=>d.id)
      send(JSON.stringify({groups:[{name:"资料复核",ids:[a,b]}],relations:[{a,b,reason:"共同检索",confidence:0.9}]}),"stop")
      return res.end("data: [DONE]\n\n")
    }
    if (r.messages[0].content?.startsWith?.("从截图识别文字整理待核实事项。")){
      assert.equal(r.messages.length,2)
      assert.equal(typeof input.content,"string")
      assert(input.content.replaceAll(" ","").toUpperCase().includes("HELLO"))
      assert(!r.tools)
      send(JSON.stringify({items:[{title:"核对候选",owner:"待确认",quote:input.content.trim()}]}),"stop")
      return res.end("data: [DONE]\n\n")
    }
    if (settingsFixture(r, send, res) || digestFixture(r, send, res, pending)) return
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
    if(typeof input.content==="string" && input.content.startsWith("pack-probe-")){
      res.writeHead(200,{"Content-Type":"application/json"})
      const respond=()=>res.end(JSON.stringify({choices:[{index:0,message:{role:"assistant",content:"校验结束"},finish_reason:"stop"}],usage}))
      if(input.content==="pack-probe-wait")pending.set(input.content,respond)
      else respond()
      return
    }
    const receipt=input.role==="tool" ? JSON.parse(input.content) : null
    if (r.messages.findLast(m=>m.role==="user")?.content==="loop-shadow") {
      assert(r.tools.some(t=>t.function.name==="execution_contract_propose"))
      assert(!r.tools.some(t=>t.function.name==="shell_exec"))
      const args={tool:"shell_exec",expect:{exit:0,net:false,writes_prefix:["private-path"]}}
      const action={name:"execution_contract_propose",arguments:JSON.stringify(args)}
      if(receipt)assert.deepEqual(receipt.data,{registered:true,tool:"shell_exec",shadow:true,execution_granted:false,observed:false})
      const message=receipt ? {role:"assistant",content:"只是建议"} :
        {role:"assistant",content:null,tool_calls:[{index:0,id:"shadow",type:"function",function:action}]}
      res.writeHead(200,{"Content-Type":"application/json"})
      return res.end(JSON.stringify({choices:[{index:0,message,finish_reason:receipt?"stop":"tool_calls"}],usage}))
    }
    assert(!r.tools?.some(t=>t.function.name==="execution_contract_propose"))
    if (r.messages.findLast(m=>m.role==="user")?.content==="loop-needs-user") {
      const invoke=(id,name,args)=>({id,type:"function",function:{name,arguments:JSON.stringify(args)}})
      const pausedReceipt=receipt?.data?.status==="paused"
      const preflightRejected=receipt?.success===false
      if(pausedReceipt){
        assert.equal(r.tools,undefined)
        assert.deepEqual(receipt.data,{status:"paused",item_id:"live:0"})
      } else if(preflightRejected){
        // Phase 1A whole-batch preflight rejects trailing tools after `loop_declare_blocked`
        // before executing ANY tool in the batch; model recovers by declaring blocked alone.
        assert(r.tools.some(t=>t.function.name==="loop_declare_blocked"))
      } else {
        assert(r.tools.some(t=>t.function.name==="loop_declare_blocked"))
        if(receipt)assert.equal(receipt.data.items[0].done,false)
      }
      const tool_calls=preflightRejected ? [
        invoke("block-solo","loop_declare_blocked",{item_id:"live:0",reason:"请确认目标工作区"}),
      ] : receipt ? [
        invoke("block","loop_declare_blocked",{item_id:"live:0",reason:"请确认目标工作区"}),
        invoke("must-not-execute","list_tabs",{}),
      ] : [
        invoke("plan","run_progress_propose",{items:[{text:"核对工作区",tool:"list_tabs",done:true}]}),
      ]
      const message=pausedReceipt ? {role:"assistant",content:"请确认目标工作区"} : {role:"assistant",content:null,tool_calls}
      res.writeHead(200,{"Content-Type":"application/json"})
      return res.end(JSON.stringify({choices:[{index:0,message,finish_reason:pausedReceipt?"stop":"tool_calls"}],usage}))
    }
    if(input.content==="whitelist-only"){
      res.writeHead(200,{"Content-Type":"application/json"})
      return res.end(JSON.stringify({choices:[{index:0,message:{role:"assistant",content:"核对完成"},finish_reason:"stop"}],usage}))
    }
    const denied=receipt?.error_code==="user_denied" || receipt?.data?.status==="completed" && !r.tools
    const index = r.messages[0].content?.match?.(/^你是独立的文字分析助手。.*任务：(?:Plan: [^\n]+\nTask: verify\nAttempt: 1\nGoal:\n)?index-check-(search_knowledge|search_threads)-(allow|deny|revoke|revoked-denial|global-off)(?:\nDepends on:.*)?$/s)
    const pageRead=r.messages[0].content?.startsWith?.("你是独立的文字分析助手。")&&r.messages[0].content.includes("\nGoal:\napproved-article-read\n")
    if(pageRead&&!denied) {
      assert.deepEqual(r.tools.map(t=>t.function.name).sort(),["get_page_text","list_tabs"])
      assert.equal(r.tools.find(t=>t.function.name==="get_page_text").function.parameters.properties.review_comparison,undefined)
    }
    if(denied)assert(!r.tools)
    else if(index)assert.deepEqual(r.tools.map(t=>t.function.name),[index[1]])
    else assert(r.tools.some(t=>t.function.name==="list_tabs"))
    const proposed=receipt?.data?.items
    const askPage=pageRead&&Array.isArray(receipt?.data)
    const finish=!!receipt && !proposed && !askPage
    const propose=input.content==="loop-check"
    if(propose)assert(r.tools.some(t=>t.function.name==="run_progress_propose"))
    const items=["观察原页","复核结果"].map(text=>({text,tool:"list_tabs",done:true}))
    const read=askPage ? ["get_page_text",{tabId:receipt.data[0].id}] : index && !receipt ? [index[1],{query:index[1]==="search_knowledge"?"lookup-note":"only-metadata"}] : delegation.get(input.content)??{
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
// Vision compiles its recognition graph on first use in a clean macOS
// home. Verify that cold path separately, in this same disposable home,
// before measuring the ordinary paired RPC with the unchanged deadline.
if(!materials&&process.platform==="darwin"){
  const cold=execFileSync(bin,["--exact","store::host_activity::tests::synthetic_vision","--ignored","--nocapture"],{env,cwd:dir,encoding:"utf8"})
  assert.match(cold,/1 passed; 0 failed/)
  console.log("PASS cold Vision recognition in fresh home",cold.match(/finished in [0-9.]+s/)?.[0])
}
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
      const reply=await take(queue,m=>m.id===id&&m.type!=="file.upload_status",data.op?type+"/"+data.op:type)
      if(expected)assert.equal(reply.type,expected,JSON.stringify(reply).slice(0,240))
      return reply
    }
    await c.connectStored()
    await next("connected")
    return {queue,c,send,next,rpc}
  }
  const a=await client()
  if(materials){
    await materials.exerciseMaterials({a,calls,command})
  }else{
  for(const [click,type,field,value] of [["open-todos","ui.open_sidepanel","destination","screenshot_todo"],["open-confirm","ui.command","action","open_confirm_center"]]){
    assert((await command(click)).opening_view)
    const view=await a.next(type)
    assert.equal(view[field],value)
    const result={type:type+".result",id:view.id,[field]:value,ok:true}
    a.send({...result,id:"wrong"})
    await a.rpc("thread.list",{},"thread.list")
    assert((await command("status")).opening_view)
    a.send(result)
    await a.rpc("thread.list",{},"thread.list")
    assert.match((await command("status")).handoff,/已在 Chrome/)
  }
  assert.equal((await a.rpc("user_env.set",{vars:{SAMPLE_TOKEN:"nop"},user_gesture:true},"error")).error_code,"DESKTOP_APPROVAL_REQUIRED")
  await command("enable-vars")
  assert.equal((await a.rpc("user_env.set",{vars:{SAMPLE_TOKEN:"nop"}},"error")).error_code,"DESKTOP_APPROVAL_REQUIRED")
  const b=await client()
  assert(!(await command("open-todos")).opening_view)
  console.log("PASS native desktop opens only fixed browser views with matching single-peer receipt")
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
  await exerciseDirectories(a, b, command)
  const {matchingProjectReply}=req("tsx/cjs/api").require(join(repo,"chrome-extension/src/sidepanel/utils/project-request.ts"),here)
  async function projects(peer,type,data) {
    const reply=await peer.rpc(type,data)
    assert(matchingProjectReply(reply,type,data),JSON.stringify(reply))
    return reply
  }
  const op=(revision,data)=>({...data,user_gesture:true,expected_revision:revision,operation_id:crypto.randomUUID()})
  const initial=await projects(a,"project.list",{})
  const create=op(initial.revision,{name:" Cafe\u0301 记录 "})
  assert.equal((await a.rpc("project.create",{...create,user_gesture:false},"project.error")).error_code,"PROJECT_INVALID")
  const group=await projects(a,"project.create",create)
  const project_id=group.project.id
  assert.equal(group.project.name,"Café 记录")
  assert.equal((await projects(b,"project.create",create)).unchanged,true)
  assert.equal((await b.rpc("project.rename",op(initial.revision,{project_id,name:"旧名称"}),"project.error")).error_code,"PROJECT_CONFLICT")
  const groupName=await projects(b,"project.rename",op(group.revision,{project_id,name:"资料汇总"}))
  const assigned=await projects(a,"thread.project.set",op(groupName.revision,{project_id,thread_id:"first"}))
  assert.equal((await b.rpc("thread.select",{thread_id:"first"},"thread.messages")).project_id,project_id)
  assert.equal((await b.rpc("thread.list",{},"thread.list")).threads.find(t=>t.id==="first").project_id,project_id)
  const first={type:"chat.create",thread_id:"first",message:"hold-first",clientMessageId:"one"}
  a.send(first)
  const receipt=await b.next("chat.user","first")
  assert.equal(receipt.client_message_id,"one")
  assert.equal((await b.rpc("board.get",{thread_id:"first"},"board.get")).writable,false)
  assert.equal((await b.rpc("board.add_hint",{thread_id:"first",text:"不可抢先占有"},"error")).error,"BOARD_NOT_OWNED")
  assert.equal((await b.rpc("chat.abort",{thread_id:"first"},"chat.error")).error,"TURN_NOT_OWNED")
  for(const type of ["chat.create","chat.steer"]){
    assert.equal((await b.rpc(type,{thread_id:"first",enqueue:true,message:"intrusion"},"chat.error")).error,"TURN_NOT_OWNED")
  }
  assert.equal((await b.rpc("thread.update",{thread_id:"first",updates:{tool_whitelist:[]}},"error")).error,"TURN_NOT_OWNED")
  const current=await a.rpc("board.get",{thread_id:"first"},"board.get")
  assert.equal(current.raw_board,null)
  assert.equal(current.writable,true)
  const toArchive=op(assigned.revision,{project_id})
  assert.equal((await b.rpc("project.archive",toArchive,"project.error")).error_code,"PROJECT_THREAD_BUSY")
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
  const archived=await projects(b,"project.archive",toArchive)
  assert.equal((await a.rpc("thread.project.set",op(archived.revision,{project_id,thread_id:"second"}),"project.error")).error_code,"PROJECT_ARCHIVED")
  const restoredGroup=await projects(a,"project.restore",op(archived.revision,{project_id}))
  await projects(b,"thread.project.set",op(restoredGroup.revision,{project_id:null,thread_id:"first"}))
  assert.equal((await a.rpc("thread.select",{thread_id:"first"},"thread.messages")).project_id,null)
  console.log("PASS original project reply validator, normalized names, conflicts, atomic membership, active task rejection and restore")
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
  {
    const before=calls.length
    const draft={base_url:cfg.config.llm.base_url,model_name:"probe-local",native_vision:"auto",protocol:"openai",client_header_profile:"none"}
    for(const bad of [{api_key:"do-not-use"},{base_url:"http://127.0.0.1:23401/v1"},{protocol:"anthropic"},{extra_headers:{}}]){
      const err=await a.rpc("config.test",{llm_override:{...draft,...bad}},"config.testResult")
      assert.equal(err.ok,false)
      assert(!JSON.stringify(err).includes("do-not-use"))
    }
    assert.equal(calls.length,before)
    const verified=await a.rpc("config.test",{llm_override:draft},"config.testResult")
    assert(verified.ok && verified.native_vision)
    assert.equal(verified.model_name,draft.model_name)
    assert.equal(calls.length,before+2)
    const probes=calls.slice(before)
    assert(probes.every(c=>!c.tools && c.messages.length===1 && c.model==="probe-local"))
    assert(probes[1].messages[0].content.some(p=>p.type==="image_url"))
    assert.equal((await b.rpc("config.testVision",{},"config.testVisionResult")).ok,true)
    assert.equal((await a.rpc("config.get",{},"config.updated")).config_revision,cfg.config_revision)
    const once=await a.rpc("llm.oneshot",{system_prompt:"请为笔记本命名",user_content:"春季培训"},"llm.oneshot_result")
    assert.equal(once.text,"来自春季培训")
    assert(!calls.at(-1).tools && calls.at(-1).messages.length===2)
    const hold=a.rpc("llm.oneshot",{system_prompt:"请为笔记本命名",user_content:"hold-notebook"},"llm.oneshot_result")
    for(let i=0;i<200 && !pending.has("hold-notebook");i++)await new Promise(r=>setTimeout(r,10))
    assert(pending.has("hold-notebook"))
    assert.equal((await a.rpc("config.test",{},"config.testResult")).ok,false)
    assert.equal((await b.rpc("settings.test",{},"config.testResult")).ok,true)
    pending.get("hold-notebook")()
    assert.equal((await hold).ok,true)
    console.log("PASS connection/vision probe, no credential remapping, private notebook title and parallel peer isolation")
  }
  const {exerciseMiniTranslation}=await import("./host-screenshot.mjs")
  await exerciseMiniTranslation(a,b,calls,pending)
  if(process.platform==="darwin"){
    const {exerciseScreenshots}=await import("./host-screenshot.mjs")
    await exerciseScreenshots(a,b,calls)
  }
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
  assert.equal((await command("toggle")).tools,true)
  const overlayAfterTools=await command("toggle")
  assert(overlayAfterTools.overlay && overlayAfterTools.busy && !overlayAfterTools.tools)
  assert.equal((await a.rpc("thread.select",{thread_id:"first"},"thread.messages")).run_status,"llm")
  console.log("PASS closing browser tools preserves the overlay lease and its independent text turn")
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
  assert.equal((await a.rpc("thread.update",{thread_id:independent.thread_id,updates:{tool_whitelist:[]}},"error")).error,"desktop_turn")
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
  await exerciseSettings(a,b,calls,path=>req("tsx/cjs/api").require(join(repo,"chrome-extension/src",path),here))
  const file=content=>({type:"text/plain",name:"memo.txt",content:Buffer.from(content).toString("base64")})
  const upload={type:"file.upload",thread_id:"docs",message:"总结",files:[file("唯一附件正文")],clientMessageId:"att"}
  {
    const before=calls.length
    const settings=await a.rpc("config.get",{},"config.updated")
    const limits=await a.rpc("config.set",{config_revision:settings.config_revision,config:{file_upload_max_tokens:1000}},"config.updated")
    const denied=await a.rpc("file.upload",{thread_id:"docs",message:"未发给模型",files:[file("字".repeat(667))]},"file.upload_error")
    assert.match(denied.error,/Token/)
    assert.equal(calls.length,before)
    assert.equal((await b.rpc("config.get",{},"config.updated")).config.file_upload.max_file_tokens,1000)
    await a.rpc("config.set",{config_revision:limits.config_revision,config:{file_upload_max_tokens:settings.config.file_upload.max_file_tokens}},"config.updated")
    console.log("PASS lower per-document budget enforced before submission across authenticated panels")
  }
  await command("grant-fixture-disclosure")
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
  await a.rpc("thread.list",{},"thread.list")
  assert.equal((await b.rpc("board.add_hint",{thread_id:staged.thread_id,text:"staged"},"error")).error,"BOARD_NOT_OWNED")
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
    const part={...slow,data:"]",index:1,id:"late-part"}
    const finish={...slow,part_count:2,id:"late-retry"}
    for(const [type,data] of [["file.upload.part",part],["file.upload",finish]]){
      const late=await a.rpc(type,data,"file.upload_error")
      assert.equal(late.upload_id,slow.upload_id)
      assert.match(late.error,/超时/)
      a.send({type,...data}) // duplicate RPC
    }
    a.send({...slow,type:"file.upload",part_count:2}) // uncorrelated continuation
    await a.rpc("thread.select",{thread_id:"limit"},"thread.messages")
    assert(!a.queue.some(m=>m.type==="file.upload_error" && m.thread_id==="limit"))
    assert(!b.queue.some(m=>m.upload_id===slow.upload_id))
  }
  const cancelParse={thread_id:"limit",upload_id:crypto.randomUUID()}
  const beforeCancel=calls.length
  a.send({...cancelParse,type:"file.upload.part",index:0,data:JSON.stringify([file("must-not-send")])})
  assert.equal((await a.rpc("chat.create",{thread_id:"limit",message:"must-wait"},"chat.error")).error,"thread_busy")
  await command("cancel-parse")
  const processing=await a.next("file.upload_error","limit",m=>m.id==="cancel-upload")
  assert.equal(processing.upload_id,cancelParse.upload_id)
  assert.match(processing.error,/取消/)
  assert((await a.next("chat.aborted","limit",m=>m.id==="cancel-parse")).cancelled)
  await a.rpc("thread.select",{thread_id:"limit"},"thread.messages")
  assert(!b.queue.some(m=>m.upload_id===cancelParse.upload_id))
  assert(!a.queue.some(m=>m.type==="file.upload_error" && m.thread_id==="limit"))
  assert.equal(calls.length,beforeCancel)
  console.log("PASS concurrent uploads, per-owner abort, timeout and parser cancellation correlated per RPC")
  const retry={...upload,thread_id:"limit",clientMessageId:"hold-file-id",message:"hold-upload"}
  a.send(retry)
  await a.next("chat.token","limit")
  const probe={thread_id:"limit",clientMessageId:"hold-file-id"}
  assert.equal((await b.rpc("file.upload.part",{...staged,data:"[",index:0},"file.upload_error")).error,"thread_busy")
  assert.equal((await b.rpc("chat.receipt",probe,"chat.receipt")).replay_state,"running")
  assert.equal((await b.rpc("file.upload",retry,"file.upload_error")).error,"thread_busy")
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
  if(process.platform==="darwin"){
    const disabled=await a.rpc("computer.maximum.review",{},"computer.maximum.reviewed")
    assert.deepEqual(disabled.launch_blockers,["tools_disabled","no_apps"])
    assert.deepEqual(disabled.apps,[])
    assert.equal(disabled.receiver,null)
  }
  await command("toggle")
  if(process.platform==="darwin"){
    const empty=await a.rpc("computer.maximum.review",{},"computer.maximum.reviewed")
    assert.deepEqual(empty.launch_blockers,["no_apps"])
    await command("select-calculator")
    await a.rpc("computer.maximum.arm",{review_id:empty.review_id,images:false,confirmation_phrase:"我了解风险"},"computer.maximum.error")
    const list=await a.rpc("apps.list",{},"apps.list")
    assert.equal(list.entries[0].token,"mac.app.calculator")
    assert.equal(list.entries[0].coordinateAllowed,false)
    const candidates=(await a.rpc("apps.enumerate",{},"apps.enumerate.result")).candidates
    assert.equal(candidates.length,4)
    assert(candidates.every(c=>c.bundleId.startsWith("com.apple.") && !c.path && !c.exe))
    const calculator={token:"mac.app.calculator",intent:"open",user_gesture:true}
    assert.equal((await a.rpc("apps.add",{kind:"gui",origin:"manual-paste",path:"/never-probed"},"error")).family,"apps")
    assert.equal((await a.rpc("apps.window",{...calculator,argv:["inert"]},"error")).family,"apps")
    assert.equal((await a.rpc("computer.set_enabled",{enabled:true},"error")).family,"apps")
    assert.equal((await a.rpc("computer.model.get_state",{},"computer.model.state")).canDownload,false)
    assert.equal((await a.rpc("computer.model.install_deps",{source:"settings"},"error")).family,"computer.model")
    // No approval ever reaches AppKit. Cancellation and the corresponding
    // private receipt must remain with the verified originating connection.
    const proposed=await a.rpc("apps.window",calculator,"computer.task.event")
    assert.equal(proposed.event,"started")
    const windowTask={task_id:proposed.taskId}
    assert.equal((await b.rpc("computer.task.abort",windowTask,"computer.task.abort.ack")).matched,0)
    assert.equal((await a.rpc("computer.task.abort",windowTask,"computer.task.abort.ack")).matched,1)
    const cancelledWindow=await a.next("computer.task.event",null,m=>m.taskId===proposed.taskId)
    assert.equal(cancelledWindow.event,"finished")
    assert.equal(cancelledWindow.ok,false)
    assert.equal((await b.rpc("computer.evidence.open",windowTask,"computer.evidence.open.result")).ok,false)
    assert.equal((await a.rpc("computer.evidence.open",windowTask,"computer.evidence.open.result")).scope,"desktop_receipt")
    assert.equal((await a.rpc("computer.task.abort",windowTask,"computer.task.abort.ack")).matched,0)
    assert(!b.queue.some(m=>m.taskId===proposed.taskId))
    console.log("PASS fixed native targets, rejected paths, no Python installation, owner-only window cancellation and receipt")
    const review=await a.rpc("computer.maximum.review",{},"computer.maximum.reviewed")
    assert.equal(review.scope,"launch_only")
    assert.deepEqual(review.launch_blockers,[])
    assert.deepEqual(review.apps.map(app=>app.token),["mac.app.calculator"])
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
  const {exerciseMiniSearch}=await import("./host-mini-search.mjs")
  await exerciseMiniSearch(a,b)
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
  {
    const {buildKnowledgeGraphRequest,parseKnowledgeGraphPayload}=req("tsx/cjs/api").require(join(repo,"chrome-extension/src/knowledge-graph/wire.ts"),here)
    a.send({type:"knowledge.import",content:"other-private-body",title:"补充",tags:["检索"],user_gesture:true})
    await a.next("knowledge.list",null,m=>m.imported?.title==="补充")
    const before=calls.length
    const blocked=await a.rpc("knowledge.graph",{organize:true},"knowledge.graph")
    assert(blocked.organize_error)
    assert.equal(calls.length,before)
    const request=buildKnowledgeGraphRequest({llmLabels:false,id:"kg.test",organize:true})
    const ack=await a.rpc(request.type,request,request.type)
    assert.equal(ack.organizing,true)
    const graph=parseKnowledgeGraphPayload(await a.next("knowledge.graph",null,r=>r.id===request.id&&!r.organizing))
    assert.equal(graph.nodes.length,2)
    assert.equal(graph.edges.length,1)
    assert.equal(graph.relations[0].reason,"共同检索")
    assert.equal(graph.organized,true)
    assert(!JSON.stringify(graph).includes("other-private-body"))
    assert.equal(calls.length,before+1)
    const group=graph.nodes[0].group_key
    const lock=buildKnowledgeGraphRequest({llmLabels:false,id:"kg.lock",lockGroup:group})
    const locked=parseKnowledgeGraphPayload(await a.rpc(lock.type,lock,lock.type))
    assert.equal(locked.labels[group].locked,true)
    assert.equal((await b.rpc("knowledge.graph",{},"knowledge.graph")).labels[group].locked,true)
    assert.equal(calls.length,before+1)
    const snapshot=graph.nodes[0].id
    const suggest={id:snapshot,user_gesture:true}
    assert((await a.rpc("knowledge.suggest",{id:snapshot},"knowledge.suggest")).extract_error)
    assert.equal((await a.rpc("knowledge.suggest",suggest,"knowledge.suggest")).suggested.description,"仅给出建议")
    a.send({type:"knowledge.get",id:snapshot})
    assert.equal((await a.next("knowledge.doc",null,m=>m.doc.id===snapshot)).doc.description,"")
    const preview={id:"kp-"+crypto.randomUUID(),user_gesture:true,content:"pause-extract"}
    const beforePreview=calls.length
    assert.notEqual((await a.rpc("knowledge.preview",{...preview,id:"kp-"+crypto.randomUUID()},"knowledge.preview")).extract_pending,true)
    await a.rpc("thread.list",{},"thread.list")
    assert.equal(calls.length,beforePreview,"a file selection alone must not start metadata extraction")
    preview.suggest_metadata=true
    assert.equal((await a.rpc("knowledge.preview",preview,"knowledge.preview")).extract_pending,true)
    for(let i=0;i<150&&!pending.has("pause-extract");i++)await new Promise(r=>setTimeout(r,10))
    assert(pending.has("pause-extract"))
    await b.rpc("knowledge.preview_cancel",{id:preview.id},"knowledge.preview_cancel")
    await a.rpc("knowledge.preview_cancel",{id:preview.id},"knowledge.preview_cancel")
    const cancelled=await a.next("knowledge.preview_suggested",null,m=>m.id===preview.id)
    assert(cancelled.extract_error&&!cancelled.suggested)
    pending.get("pause-extract")()
    console.log("PASS reader suggestions stay drafts, canceled preview cannot land on another request")
    console.log("PASS real graph wire, manual local catalog organization, metadata-only projection, locked group snapshot and no implicit model call")
  }
  const {exerciseFleet}=await import("./host-fleet.mjs")
  await exerciseFleet({a,b,calls,pending,delegation,command})
  const {exercisePacks}=await import("./host-packs.mjs")
  await exercisePacks({a,b,calls,pending})
  const channel=req("tsx/cjs/api").require(join(repo,"chrome-extension/src/sidepanel/components/history-export-channel.ts"),here)
  const approveHistory=confirmation_id=>({type:"security.confirmation.response",approved:true,confirmation_id,stop_thread:false,add_to_whitelist:[]})
  const nextHistory=()=>a.next("security.confirmation.request",null,v=>v.tool_name==="history.export")
  const scope={thread_id:"second",format:"json"}
  const operations=(await a.rpc("history.query",{thread_id:"second"},"history.result")).operations
  assert(operations.some(o=>o.tool_name==="list_tabs"&&o.success===1))
  assert(!JSON.stringify(operations).includes("example.test"))
  const askRange=a.rpc("history.export",scope,"history.exported")
  const previewRange=await nextHistory()
  b.send(approveHistory(previewRange.confirmation_id))
  await b.rpc("thread.list",{},"thread.list")
  assert(!b.queue.some(v=>v.type==="history.exported"))
  a.send({...approveHistory(previewRange.confirmation_id),approved:false})
  assert((await askRange).error)
  const expired=a.rpc("history.export",scope,"history.exported")
  await nextHistory()
  await command("expire-history")
  assert.match((await expired).error,/超时/)
  const change=a.rpc("history.export",scope,"history.exported")
  const changePrompt=await nextHistory()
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
  a.send(approveHistory(changePrompt.confirmation_id))
  assert.match((await change).error,/变化/)
  await a.rpc("chat.create",{thread_id:"second",message:"do-not-run-2",enqueue:true},"chat.enqueued")
  a.send({type:"security.confirmation.response",confirmation_id:deny.confirmation_id,approved:false})
  assert.equal((await a.next("chat.done","second")).content,"已尊重拒绝")
  const eventList=await a.rpc("history.failure_events",scope,"history.failure_events")
  const event=eventList.events.find(e=>e.outcome==="denied")
  assert(event&&!event.auto_retry&&event.stage==="confirmation")
  const subset=channel.requestHistoryExport(event.event_id,"markdown",5000)
  const exportOne=a.rpc("history.failure_events",{event_id:event.event_id,format:"markdown",limit:1},"history.failure_events")
  const question=await nextHistory()
  a.send(approveHistory(question.confirmation_id))
  assert(channel.deliverHistoryExport(await exportOne))
  const part=await subset
  assert(part.ok&&channel.exportText(part).includes("denied"))
  const expectedRange=channel.requestHistoryRangeExport("json",5000)
  const report=a.rpc("history.export",scope,"history.exported")
  a.send(approveHistory((await nextHistory()).confirmation_id))
  const redacted=await report
  assert(redacted.data.every(v=>v.thread_id==="second"&&!("params" in v)&&!("result_summary" in v)))
  assert(redacted.data.some(v=>v.outcome==="cancelled"))
  assert(!JSON.stringify(redacted).includes("example.test"))
  assert(channel.deliverHistoryRangeExport(redacted))
  assert((await expectedRange).ok)
  console.log("PASS real history panel export channels, denial, cancel, deadline, changed report and socket isolation")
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
  await a.rpc("thread.create",{id:"needs-user"},"thread.created")
  const blockedTurn={thread_id:"needs-user",user_gesture:true}
  await a.rpc("task_loop.arm",blockedTurn,"task_loop.armed")
  a.send({type:"chat.create",thread_id:"needs-user",message:"loop-needs-user"})
  const paused=await a.next("task_loop.status","needs-user",m=>m.phase==="blocked")
  assert.equal(paused.status,"paused")
  assert.equal(paused.done,0)
  assert.match(paused.detail,/请确认目标工作区/)
  await a.next("chat.done","needs-user")
  const savedBlocker=(await a.rpc("thread.list",{},"thread.list")).threads.find(t=>t.id==="needs-user")
  assert.deepEqual(savedBlocker.loop_state.blocked,{item_id:"live:0",reason:"请确认目标工作区"})
  assert.equal(savedBlocker.run_progress.items[0].done,false)
  assert(!a.queue.some(m=>m.thread_id==="needs-user" && ["tool.execute","security.confirmation.request"].includes(m.type)))
  await a.rpc("thread.run_progress.toggle",{thread_id:"needs-user",item_id:"live:0"},"error")
  await a.rpc("task_loop.arm",blockedTurn,"error")
  assert.equal((await a.rpc("task_loop.arm",{...blockedTurn,resume:true},"task_loop.armed")).started,true)
  const resumePrompt=await a.next("security.confirmation.request","needs-user")
  await b.rpc("thread.run_progress.toggle",{...blockedTurn,item_id:"live:0"},"error")
  a.send({...approve,confirmation_id:resumePrompt.confirmation_id,nonce_response:resumePrompt.nonce_challenge})
  const resumed=await a.next("tool.execute")
  a.send({type:"tool.result",tool_call_id:resumed.tool_call_id,result:{success:true,data:[]}})
  await a.next("chat.done","needs-user")
  assert.equal((await a.next("task_loop.status","needs-user",v=>v.status==="completed")).done,1)
  console.log("PASS blocker persists without progress, skips batched tools and restores only after explicit resume and new receipt")
  await a.rpc("thread.create",{id:"shadow"},"thread.created")
  await a.rpc("task_loop.arm",{thread_id:"shadow",user_gesture:true,execution_contract_shadow:true},"task_loop.armed")
  a.send({type:"chat.create",thread_id:"shadow",message:"loop-shadow"})
  await a.next("chat.done","shadow")
  const summaryRow=(await a.rpc("thread.list",{},"thread.list")).threads.find(t=>t.id==="shadow")
  assert.deepEqual(summaryRow.loop_state.contract,{exit:0,net:false,writes_prefix_count:1,hwnd_stable:null})
  assert(!JSON.stringify(summaryRow).includes("private-path"))
  assert.equal(summaryRow.loop_state.status,"stopped_no_checklist")
  assert(!a.queue.some(m=>m.thread_id==="shadow" && ["tool.execute","security.confirmation.request"].includes(m.type)))
  console.log("PASS opt-in contract metadata only, no execution, no private paths, no progress inferred")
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
  rejoined.send({type:"fleet.status"})
  const returningWorkers=(await rejoined.next("fleet.status")).workers
  const sealedWorker=returningWorkers.find(w=>w.parent_thread_id==="fleet")
  assert(sealedWorker)
  await rejoined.rpc("worker.pause",{worker_id:sealedWorker.id},"error")
  assert.equal((await command("worker-check")).pending,false)
  const detached=returningWorkers.find(w=>w.parent_thread_id==="reconnect-eligible")
  assert(detached && !detached.occupied)
  const orphan={worker_id:detached.id}
  for(const yes of [false,true]) {
    const request=rejoined.rpc("worker.pause",orphan,yes?"worker.updated":"error")
    let pending=false
    for(let i=0;i<30 && !pending;i++){
      pending=(await command("worker-check")).pending
      if(!pending)await delay(10)
    }
    assert(pending)
    await command(yes?"worker-yes":"worker-no")
    const answer=await request
    if(yes)assert.equal(answer.worker.paused,true)
    else assert.equal(answer.error,"WORKER_NOT_OWNED")
  }
  assert.equal((await rejoined.rpc("worker.resume",orphan,"worker.updated")).worker.paused,false)
  console.log("PASS rejoining cannot inherit control, confirmation required for one detached worker")
  await exerciseObsidian(rejoined,command,calls)
  await exercisePackInstall(rejoined,command,calls)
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
  }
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
