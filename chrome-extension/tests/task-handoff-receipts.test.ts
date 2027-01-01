import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import ts from "typescript"
import { TaskHandoffReceipts } from "../src/background/task-handoff-receipts"
import { workspaceSenderAllowed } from "../src/background/workspace-sender"

const frame = (thread_id:string, id:string) => ({
  type:"chat.create", browser_handoff:true, thread_id, id, clientMessageId:id,
})
const accepted = (thread_id:string, client_message_id:string) => ({
  type:"chat.user", thread_id, client_message_id, message_id:"stored-" + client_message_id,
})
const rejected = (thread_id:string, request_id:string) => ({
  type:"chat.error", request_type:"chat.create", thread_id, request_id, secondary_request:true,
})

test("a handoff waits for the actual user receipt, with independent threads and explicit rejection", async () => {
  const receipts = new TaskHandoffReceipts()
  const sent: object[] = []
  const write = (data:object) => { sent.push(data); return true }
  const a = receipts.send(frame("A","a"),()=>true,write)
  const b = receipts.send(frame("B","b"),()=>true,write)
  assert.equal(await receipts.send(frame("A","a"),()=>true,write),false)
  receipts.receive(accepted("A","b"))
  receipts.receive(rejected("B","a"))
  receipts.receive({...accepted("B","b"),message_id:undefined})
  receipts.receive({...rejected("A","a"),request_type:"chat.steer"})
  receipts.receive(rejected("B","b"))
  receipts.receive(accepted("B","b"))
  assert.equal(await b,false)
  receipts.receive(accepted("A","a"))
  assert.equal(await a,true)
  assert.deepEqual(sent,[frame("A","a"),frame("B","b")])
})

test("a timeout never resubmits, and a late acknowledgement cannot consume a manual retry", async () => {
  const receipts = new TaskHandoffReceipts(10)
  let writes = 0
  const write = () => { writes++; return true }
  assert.equal(await receipts.send(frame("A","first"),()=>true,write),false)
  assert.equal(writes,1)
  const retry = receipts.send(frame("A","retry"),()=>true,write)
  receipts.receive(accepted("A","first"))
  receipts.receive(rejected("A","retry"))
  assert.equal(await retry,false)
  assert.equal(writes,2)
})

test("handoff receipts respect cancellation, delivery failure and socket replacement", async () => {
  const receipts = new TaskHandoffReceipts()
  let connected = true
  const send = (thread:string, id:string) => receipts.send(frame(thread,id),()=>connected,()=>true)
  const a = send("A","a"), b = send("B","b")
  receipts.cancel("A")
  receipts.receive(accepted("B","b"))
  assert.deepEqual(await Promise.all([a,b]),[false,true])
  const stale = send("A","stale")
  connected = false
  receipts.receive(accepted("A","stale"))
  assert.equal(await stale,false)
  connected = true
  const pending = send("B","new")
  receipts.cancel()
  assert.equal(await pending,false)
  assert.equal(await receipts.send(frame("B","failed"),()=>true,()=>false),false)
  assert.equal(await receipts.send(frame("B","closed"),()=>true,()=>{throw Error("closed")}),false)
  const immediate = await receipts.send(frame("B","fast"),()=>true,()=>{
    receipts.receive(accepted("B","fast"))
    return true
  })
  assert.equal(immediate,true)
})

test("actual worker checks the displayed window token and waits for a matching desktop decision", async () => {
  const path = "src/background/index.ts"
  const tree = ts.createSourceFile(path,readFileSync(path,"utf8"),ts.ScriptTarget.Latest,true)
  const handler = tree.statements.find(n=>ts.isFunctionDeclaration(n) && n.name?.text==="handleRuntimeMessage")
  if (!handler) throw Error("service worker handler missing")
  const source = ts.transpileModule(handler.getText(tree)+"\nreturn handleRuntimeMessage",{
    compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.CommonJS},
  }).outputText
  let token = "first", stops = 0
  const sent: object[] = []
  const handoffReceipts = new TaskHandoffReceipts()
  const scope = {
    chrome:{runtime:{id:"owned"}},workspaceSenderAllowed,handoffReceipts,
    wsClient:{isNativeDesktop:()=>true,supportsTaskHandoff:()=>true,desktopBrowserConnectionCurrent:()=>()=>true,
      send:(message:object)=>{ sent.push(message); return true }},
    registerDeferredThreadOp:()=>({aborted:false,release(){}}),nativeSiteHint:()=>undefined,
    taskWindows:{
      token:()=>token,state:()=>"running",handoff:()=>undefined,
      takeover:async()=>{ stops++; return true },
      verifyHandoff:async(thread:string,id:string,_after:unknown,_page:unknown,send:(data:object)=>Promise<boolean>)=>
        ({ok:await send(frame(thread,id))}),
    },
  }
  const router = new Function(...Object.keys(scope),source)(...Object.values(scope))
  const request = (message:object) => new Promise<any>(resolve=>router({threadId:"A",...message},resolve,
    {id:"owned",url:"chrome-extension://owned/sidepanel.html"}))
  const status = await request({type:"browser.window.status"})
  assert.equal(status.token,"first")
  token = "second"
  const stop = {type:"browser.window.takeover",user_gesture:true}
  for (const invalid of [{},{token:status.token},{token,user_gesture:false}])
    assert.deepEqual(await request({...stop,...invalid}),{ok:false})
  assert.equal(stops,0)
  assert.deepEqual(await request({...stop,token}),{ok:true})
  assert.equal(stops,1)
  const resume = {type:"browser.window.handoff",user_gesture:true}
  const one = request({...resume,id:"one"})
  handoffReceipts.receive(rejected("A","one"))
  assert.deepEqual(await one,{ok:false})
  const two = request({...resume,id:"two"})
  handoffReceipts.receive(accepted("A","two"))
  assert.deepEqual(await two,{ok:true})
  assert.deepEqual(sent,[frame("A","one"),frame("A","two")])
})
