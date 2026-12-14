import test from "node:test"
import assert from "node:assert/strict"
import {attachTerminalPort, embeddedTerminalUrl} from "../src/background/terminal"

const tick = () => new Promise<void>(resolve => setTimeout(resolve,0))
function fixture(extra = "") {
  const id="abcdefghijklmnopabcdefghijklmnop"
  const getURL=(path:string)=>"chrome-extension://"+id+"/"+path
  let current=true,active=true,focused=true
  Object.assign(globalThis,{chrome:{
    runtime:{id,getURL},
    tabs:{get:async()=>({active,windowId:3,url})},
    windows:{get:async()=>({focused})},
  }})
  const url=embeddedTerminalUrl()+"?readonly=1&thread_id=synthetic"+extra
  const sent: any[]=[],received: any[]=[]
  let dispatch!:(m:any)=>void, disconnect!:()=>void
  const port={
    sender:{id,url,tab:{id:7,windowId:3},frameId:0},
    onMessage:{addListener(cb:typeof dispatch){dispatch=cb}},
    onDisconnect:{addListener(cb:typeof disconnect){disconnect=cb}},
    postMessage(m:unknown){received.push(m)},disconnect(){},
  }
  const transport={native:true,current:()=>current}
  const bind=()=>attachTerminalPort(port as never,m=>{sent.push(m);return true},()=>{},transport)
  const open={type:"terminal.open",id:"term.fixture",cols:90,rows:25,user_gesture:true,thread_id:"synthetic"}
  return {sent,received,bind,port,transport,open,send:(m:unknown)=>dispatch(m),disconnect:()=>disconnect(),
    stale:()=>current=false,background:()=>active=false,blur:()=>focused=false}
}
test("native channel pins the top-level extension tab, active window and selected conversation",async()=>{
  for(const mode of ["stale","background","blur","other","frame","transport","command"]){
    const f=fixture()
    if(mode==="frame")f.port.sender.frameId=1
    if(mode==="transport")f.transport.native=false
    const r=f.bind()
    if(mode==="frame"||mode==="transport"){assert.equal(r,null);continue}
    if(mode==="background")f.background()
    if(mode==="blur")f.blur()
    f.send({...f.open,...(mode==="other" && {thread_id:"different"}),...(mode==="command" && {argv:["inert"]})})
    if(mode==="stale")f.stale()
    await tick()
    assert.equal(f.sent.length,0,mode)
  }
})
test("only a bound projection receives data, never input, commands or review reports",async()=>{
  const f=fixture(),r=f.bind()!
  f.send(f.open)
  await tick()
  assert.equal(f.sent.length,1)
  const {channel,id}=f.sent[0]
  assert.equal(f.sent[0].read_only,true)
  assert.equal(channel.length,36)
  const opened={type:"terminal.opened",channel,id,platform:"darwin",read_only:true}
  const data={type:"terminal.data",channel,id,seq:1,b64:"eA==",truncated:true}
  r.handleWsFrame({...opened,channel:"other"})
  r.handleWsFrame({...data,id:"foreign"})
  assert.equal(f.received.length,0)
  r.handleWsFrame(opened)
  r.handleWsFrame(data)
  assert.equal(f.received[1].truncated,true)
  assert.ok(!JSON.stringify(f.received).includes(channel))
  for(const type of ["terminal.input","terminal.review.submit","terminal.open","terminal.focus"]){
    f.send({type,id,b64:"eA==",seq:1,report:{inert:true}})
  }
  assert.equal(f.sent.length,1)
  f.send({type:"terminal.focus",id,user_gesture:true})
  await tick()
  assert.deepEqual(f.sent[1],{type:"terminal.focus",channel,id,user_gesture:true})
  r.handleWsFrame({type:"terminal.heartbeat",channel,id})
  assert.deepEqual(f.sent[2],{type:"terminal.ping",id,channel})
  f.send({type:"terminal.ack",id,seq:1})
  assert.deepEqual(f.sent[3],{type:"terminal.ack",id,seq:1,channel})
  f.disconnect()
  r.handleWsFrame(data)
  assert.deepEqual(f.sent[4],{type:"terminal.close",id,channel})
  assert.equal(f.received.length,2)
})
test("the external review Port is separate from a PTY and pins the exact review, thread and transport",async()=>{
  const review_id=crypto.randomUUID(), id="term."+crypto.randomUUID()
  const open={type:"terminal.review.open",id,thread_id:"synthetic",review_id,user_gesture:true}
  const submit={type:"terminal.review.submit",id,user_gesture:true,report:{summary:"private review"}}
  const suffix="&review_id="+review_id
  for(const query of [suffix+"&thread_id=other",suffix+suffix,"&review_id=","&review_id=x",suffix+"&argv=x"]){
    assert.equal(fixture(query).bind(),null,query)
  }
  const f=fixture(suffix),r=f.bind()!
  for(const attempt of [f.open,{...open,user_gesture:false},{...open,thread_id:"other"},
    {...open,review_id:crypto.randomUUID()},{...open,argv:["inert"]},submit]) f.send(attempt)
  await tick()
  assert.equal(f.sent.length,0)
  f.send(open)
  await tick()
  const {channel}=f.sent[0]
  assert.deepEqual(f.sent,[{...open,read_only:true,channel}])
  const opened={type:"terminal.opened",platform:"review_only",id,channel,review_id,review_prompt:"test"}
  for(const response of [{...opened,platform:"darwin"},{...opened,channel:"other"},{...opened,review_id:"other"},
    {type:"terminal.data",id,channel,b64:"eA==",seq:1},{type:"terminal.heartbeat",channel,id}]) r.handleWsFrame(response)
  f.send(submit)
  await tick()
  assert.equal(f.sent.length,1)
  assert.equal(f.received.length,0)
  r.handleWsFrame(opened)
  for(const attempt of [f.open,{...submit,user_gesture:false},{...submit,argv:[]},{...submit,channel},
    {...submit,id:"other"},{...submit,report:{text:"分".repeat(24000)}},
    {type:"terminal.input",id,b64:"eA=="},{type:"terminal.focus",id,user_gesture:true},
    {type:"terminal.close",id},{type:"terminal.ping",id}]) f.send(attempt)
  await tick()
  assert.equal(f.sent.length,1)
  f.send(submit)
  await tick()
  assert.deepEqual(f.sent[1],{...submit,channel})
  r.handleWsFrame({type:"terminal.review.received",channel,id,review_id,receipt_id:"sample"})
  assert.equal(f.received.length,2)
  assert.equal(f.received[1].receipt_id,"sample")
  assert.ok(!JSON.stringify(f.received).includes(channel))
  f.disconnect()
  assert.deepEqual(f.sent[2],{type:"terminal.review.close",id,channel})
  assert.equal(f.sent.length,3)
})
test("native review submission cannot replay on blur, disconnect or a different socket",async()=>{
  const review_id=crypto.randomUUID(), id="term."+crypto.randomUUID()
  for(const reason of ["blur","background","stale","disconnect"] as const) {
    const f=fixture("&review_id="+review_id), relay=f.bind()!
    f.send({type:"terminal.review.open",id,thread_id:"synthetic",review_id,user_gesture:true})
    await tick()
    relay.handleWsFrame({type:"terminal.opened",platform:"review_only",id,channel:f.sent[0].channel,review_id,review_prompt:"test"})
    // A tab/window snapshot reflects focus when get() was called. Simulate
    // navigation before sampling and a socket change while awaiting the reply.
    if (reason==="background" || reason==="blur") f[reason]()
    f.send({type:"terminal.review.submit",id,user_gesture:true,report:{summary:"private"}})
    if (reason==="disconnect" || reason==="stale") f[reason]()
    await tick()
    assert.ok(!JSON.stringify(f.sent).includes("private"),reason)
  }
})
