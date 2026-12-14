// Called by the isolated GPUI fixture. Exercise the real extension's request
// helper, sender check and authenticated WSClient over its temporary socket.
import assert from "node:assert/strict"

export function settingsFixture(request, send, res) {
  if (!request.messages[0]?.content?.startsWith?.("你是 CMspark 设置助手。")) return false
  assert.equal(request.tools,undefined)
  assert.equal(request.messages.length,2)
  const user=request.messages[1].content
  const {catalog,description}=JSON.parse(user)
  assert.ok(catalog.some(c=>c.id==="chat.outputLimit"))
  assert.ok(catalog.every(c=>!c.id.startsWith("model.")))
  assert.doesNotMatch(user,/127\.0\.0\.1|api_key|fixture|base_url|vault|never-expose/)
  const changes=description==="无效建议"
    ? [{settingId:"security.permissions",after:true,reason:"越权"}]
    : [{settingId:"documents.sizeMiB",after:2,reason:"缩小上限"},
       {settingId:"tasks.reminders",after:"review",reason:"核对时间"},
       {settingId:"documents.tokens",after:9000,reason:"控制用量"}]
  send(JSON.stringify({intent:"减少占用",candidates:[{title:"保守策略",reason:"按需分批",tradeoffs:"大文件需要拆分",changes}]}),"stop")
  res.end("data: [DONE]\n\n")
  return true
}

export async function exerciseSettings(a,b,calls,load) {
  const {requestSemanticSettings}=load("sidepanel/utils/semantic-settings.ts")
  const {forwardWorkspaceRequest}=load("background/workspace-sender.ts")
  const runtime=globalThis.chrome.runtime, original=runtime.sendMessage, events=runtime.onMessage
  const listeners=new Set()
  const propose="settings.assistant.propose",apply="settings.assistant.apply"
  const read=async()=>(await a.rpc("config.get",{},"config.updated")).config
  const before=await read(), total=calls.length
  runtime.onMessage={addListener:fn=>listeners.add(fn),removeListener:fn=>listeners.delete(fn)}
  runtime.sendMessage=async frame=>{
    const {id}=runtime
    let request
    const ack=forwardWorkspaceRequest(frame,{id,url:"chrome-extension://"+id+"/sidepanel.html",frameId:0},
      id,{getState:()=>"connected",send(m){request=m;return true}})
    assert.equal(ack.ok,true)
    const reply=await a.rpc(request.type,request)
    for(const listener of listeners)listener(reply)
    return ack
  }
  const request=(type,fields)=>requestSemanticSettings(type,fields,new AbortController().signal)
  const choose=(p,indices=[0])=>({proposalId:p.id,candidateId:p.candidates[0].id,
    changeIds:indices.map(i=>p.candidates[0].changes[i].id),userConfirmed:true})
  const ask=async text=>(await request(propose,{text})).proposal
  try {
    await assert.rejects(ask("Password=fixture-secret"),/凭据/)
    const shell=await ask("如何开启 shell")
    const note=(await request(apply,choose(shell))).items[0]
    assert.equal(note.status,"manual")
    assert.equal(note.settingId,"shell.provision")
    const first=await ask("请把默认对话的单次输出上限调整为 2048 tokens")
    assert.equal(first.candidates[0].changes[0].before,before.llm.max_tokens)
    assert.deepEqual(await read(),before)
    assert.equal(calls.length,total)
    const chosen=choose(first)
    await b.rpc(apply,chosen,"settings.assistant.error")
    await assert.rejects(request(apply,{...chosen,userConfirmed:false}))
    await assert.rejects(request(apply,{...chosen,after:390000}))
    const saved=(await request(apply,chosen)).items[0]
    assert.equal(saved.status,"saved")
    assert.equal(saved.actual,2048)
    await assert.rejects(request(apply,chosen))
    assert.equal((await read()).llm.max_tokens,2048)
    const stale=choose(await ask("输出上限调整为自动"))
    const old=await b.rpc("config.get",{},"config.updated")
    const settings=await b.rpc("config.set",{config_revision:old.config_revision,config:{max_tokens:1024}},"config.updated")
    await assert.rejects(request(apply,stale),/变化/)
    assert.equal((await read()).llm.max_tokens,1024)
    await b.rpc("config.set",{config_revision:settings.config_revision,config:{max_tokens:before.llm.max_tokens}},"config.updated")
    await assert.rejects(ask("无效建议"))
    const suggestion=await ask("少传一点数据，也让我确认提醒时间")
    assert.equal(calls.length,total+2)
    assert.deepEqual(await read(),before)
    const receipt=await request(apply,choose(suggestion,[0,1]))
    assert.deepEqual(receipt.items.map(item=>item.status),["saved","manual"])
    assert.equal(receipt.items[1].destination,"todos")
    const latest=await b.rpc("config.get",{},"config.updated")
    assert.equal(latest.config.file_upload.max_file_size,2*1024*1024)
    assert.equal(latest.config.file_upload.max_file_tokens,before.file_upload.max_file_tokens)
    await a.rpc("config.set",{config_revision:latest.config_revision,config:{file_upload:before.file_upload}},"config.updated")
    assert.deepEqual(await read(),before)
    assert.equal(listeners.size,0)
    console.log("PASS private settings suggestions, explicit selection, no permission escalation, stale/replay rejection and observed receipts")
  } finally {
    runtime.sendMessage=original
    runtime.onMessage=events
  }
}
