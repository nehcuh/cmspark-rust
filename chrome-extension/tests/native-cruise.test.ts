import test from "node:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import ts from "typescript"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { forwardNativeCruise } from "../src/background/native-cruise"
import { workspaceSenderAllowed } from "../src/background/workspace-sender"
import { agentReducer, initialState } from "../src/sidepanel/store/agentStore"
import { readNativeCruise, requestCruise, type NativeCruise } from "../src/sidepanel/utils/native-cruise"
import { NativeCruiseControls } from "../src/sidepanel/components/NativeCruiseControls"
import { AUTOPILOT_ARM_PHRASE, COMPOSER_CRUISE_SLOTS } from "../src/sidepanel/components/autopilot-tier"

const off: NativeCruise = { tier:"off", pending:null, remaining:0, tools_enabled:false, available:true,
  revision:crypto.randomUUID(), expires_at:0, reason:"" }
const active: NativeCruise = { ...off, tier:"browser", tools_enabled:true, remaining:297,
  expires_at:Date.now()+300000, revision:crypto.randomUUID() }

test("native cruise is live and bounded, independent of preferences and launch authorization", () => {
  for (const invalid of [{tier:"custom"}, {revision:"opaque"}, {pending:"browser"}, {remaining:301}, {remaining:0},
    {remaining:-1}, {remaining:1.5}, {tools_enabled:false}, {available:false}, {expires_at:Date.now()-1}]) {
    assert.equal(readNativeCruise({...active,...invalid}), undefined)
  }
  assert.equal(readNativeCruise({...off, pending:"full", available:false}), undefined)
  assert.equal(readNativeCruise({...off, remaining:1}), undefined)
  assert.deepEqual(readNativeCruise({...active, private:"discard"}), active)
  const snapshot = { type:"SET_CONFIG_SNAPSHOT", config:{native_approval_policy:"manual_with_app_launch"},
    revision:"epoch:2", nativeCruise:active } as const
  const connected = agentReducer(initialState, {type:"SET_CONNECTION", state:"connected"})
  let state = agentReducer(connected, snapshot)
  state = agentReducer(state, {type:"EDIT_SETTINGS_DRAFT",config:{reasoning_effort:"high"}})
  assert.deepEqual(state.nativeCruise,active)
  assert.doesNotMatch(JSON.stringify([state.settingsDraft,state.config]), /native_cruise|297|expires_at/)
  assert.equal(agentReducer(state, {...snapshot, revision:"epoch:1", nativeCruise:off}).nativeCruise, active)
  assert.equal(agentReducer(state, {...snapshot, revision:"other:1"}).nativeCruise, undefined)
  assert.equal(agentReducer(state, {...snapshot, nativeCruise:undefined}).nativeCruise, undefined)
  assert.equal(agentReducer(state, {type:"EXPIRE_NATIVE_CRUISE",revision:off.revision}).nativeCruise, active)
  assert.equal(agentReducer(state, {type:"EXPIRE_NATIVE_CRUISE",revision:active.revision}).nativeCruise, undefined)
  for (const old of [agentReducer(state, {type:"SET_CONNECTION",state:"disconnected"}),
    agentReducer(state,{type:"OBSERVE_CODING_HISTORY_CONNECTION",state:"connecting"}),
    agentReducer(connected,{...snapshot,config:{}})]) {
    assert.equal(old.nativeCruise, undefined)
    assert.equal(agentReducer(old,{type:"SET_NATIVE_CRUISE",status:active}).nativeCruise,undefined)
  }
})

test("both menus offer four modes, distinguish the pending tier and retain immediate downgrade", () => {
  const render = (status:NativeCruise, compact=false) => renderToStaticMarkup(React.createElement(NativeCruiseControls,{status,compact}))
  for (const compact of [false,true]) {
    const html = render({...active,pending:"full_protocol"},compact)
    const prefix = compact ? "composer" : "settings"
    for (const tier of COMPOSER_CRUISE_SLOTS) {
      const tag = html.match(new RegExp(prefix + '-cruise-slot-' + tier + '"[^>]*'))![0]
      assert.equal(tag.includes("disabled"), tier !== "off")
      assert.equal(tag.includes('aria-pressed="true"'),tier === active.tier)
    }
    assert.match(html,/等待桌面批准「全自动\+协议」/)
    assert.match(html,/取消申请/)
    assert.match(html,/90 秒.*模型、地址、权限和站点.*原档位和原范围/)
    assert.doesNotMatch(html,/无人值守|启动应用|对本机全部对话生效|企业|武装|shell|netsec|osascript|host_computer/)
    assert.match(render(active,compact),/剩余 297 次/)
  }
  assert.match(render(off),/空白邮件草稿.*不会发送邮件/)
  assert.match(render(off),/8 小时或 300 次/)
  const denied = render({...off, available:false, reason:"请只保留一个连接"})
  assert.match(denied,/请只保留一个连接/)
  assert.equal(denied.match(/disabled/g)?.length,4)
})

test("actual worker router only forwards explicit commands from an owned main-frame workspace to native", () => {
  const file = "src/background/index.ts"
  const source = ts.createSourceFile(file,readFileSync(file,"utf8"),ts.ScriptTarget.Latest,true)
  const handler = source.statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === "handleRuntimeMessage")
  if (!handler) throw new Error("missing worker router")
  const js = ts.transpileModule(handler.getText(source)+"\nreturn handleRuntimeMessage",{
    compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.CommonJS},
  }).outputText
  const id = "fixture", origin = "chrome-extension://" + id
  let native = true
  const sent:unknown[] = []
  const router = new Function("wsClient","chrome","forwardNativeCruise","workspaceSenderAllowed",js)(
    {isNativeDesktop:()=>native,send:(frame:unknown)=>{sent.push(frame);return true}},
    {runtime:{id}},forwardNativeCruise,workspaceSenderAllowed)
  const route = (frame:object, url=origin+"/sidepanel.html", frameId=0) => {
    let ok = false
    router(frame,(reply:{ok:boolean})=>{ok=reply.ok},{url,id,frameId})
    return ok
  }
  const get = {type:"native.cruise.get",id:"check"}
  const set = {type:"native.cruise.set",tier:"full_protocol",id:"ask-1",expected_revision:off.revision,
    user_gesture:true,confirmation_phrase:AUTOPILOT_ARM_PHRASE}
  const stop = {type:set.type,tier:"off",id:"stop",expected_revision:active.revision,user_gesture:true}
  assert.ok(route(get))
  assert.ok(route(set,origin+"/tabs/workspace.html?view=chat"))
  assert.ok(route(stop))
  const scoped={...set,sites:["https://example.org","https://second.test:8443"]}
  assert.ok(route(scoped))
  assert.deepEqual(readNativeCruise({...active,sites:scoped.sites})?.sites,scoped.sites)
  for(const sites of [["https://*.example.org"],["https://example.org/x"],["http://test.com"],["https://a@b.org"],["https://example.org","https://example.org"],null]) {
    assert.equal(route({...set,sites}),false)
    assert.equal(readNativeCruise({...active,sites}),undefined)
  }
  assert.equal(route({...stop,sites:scoped.sites}),false)
  for (const frame of [get,set,stop]) {
    assert.equal(route(frame,origin+"/popup.html"),false)
    assert.equal(route(frame,"https://outside.invalid"),false)
    assert.equal(route(frame,origin+"/sidepanel.html",1),false)
    assert.equal(route({...frame,id:"invalid id"}),false)
    assert.equal(route({...frame,extra:true}),false)
  }
  for (const patch of [{user_gesture:false},{tier:"unattended"},{tier:"off"},{expected_revision:"invalid"},{confirmation_phrase:""}]) {
    assert.equal(route({...set,...patch}),false)
  }
  native=false
  assert.equal(route(set),false)
  assert.deepEqual(sent,[get,set,stop,scoped])
})

test("only a matching worker receipt acknowledges a request, permission changes await desktop approval", async () => {
  const original = (globalThis as any).chrome
  const sent:any[]=[]
  const listeners=new Set<(message:any,sender:any)=>void>()
  const worker={id:"fixture",url:"chrome-extension://fixture/background.js"}
  const emit=(message:any,sender:any=worker)=>listeners.forEach(listener=>listener(message,sender))
  const ctrl=new AbortController()
  const rejected = (pending:Promise<unknown>, expected:RegExp) =>
    pending.then(()=>assert.fail("expected a rejection"), error=>assert.match(error.message, expected))
  ;(globalThis as any).chrome={runtime:{
    id:worker.id, getManifest:()=>({background:{service_worker:"background.js"}}),getURL:(path:string)=>"chrome-extension://fixture/"+path,
    sendMessage:async (message:unknown)=>{sent.push(message);return {ok:true}},
    onMessage:{addListener:listeners.add.bind(listeners),removeListener:listeners.delete.bind(listeners)},
  }}
  try {
    for (const phrase of ["","我了解","“我了解风险”"]) await rejected(requestCruise(off,"full",phrase,ctrl.signal), /短语/)
    assert.equal(sent.length,0)
    const request=requestCruise(off,"full"," 我了解风险 ",ctrl.signal)
    const id=sent[0].id
    assert.deepEqual(sent[0],{type:"native.cruise.set",id,tier:"full",user_gesture:true,
      expected_revision:off.revision,confirmation_phrase:AUTOPILOT_ARM_PHRASE})
    const pending={...off,pending:"full" as const,revision:crypto.randomUUID()}
    const receipt={...pending,type:"native.cruise.status",id}
    await Promise.resolve()
    for (const source of [{id:"other"},{id:"fixture",tab:{}},{id:"fixture",frameId:0},{id:"fixture",documentId:"page"},
      {id:"fixture",url:"chrome-extension://fixture/sidepanel.html"}]) emit(receipt,source)
    emit({...receipt,id:"other"})
    assert.equal(listeners.size,1)
    emit(receipt)
    assert.deepEqual(await request,pending)
    await rejected(requestCruise(pending,"full","我了解风险",ctrl.signal),/短语/)
    const stop=requestCruise(active,"off","",ctrl.signal)
    assert.deepEqual(sent[1],{type:"native.cruise.set",id:sent[1].id,tier:"off",user_gesture:true,expected_revision:active.revision})
    emit({...off,type:receipt.type,id:sent[1].id})
    assert.deepEqual(await stop,off)
    const stale=requestCruise(active,"off","",ctrl.signal)
    emit({type:"error",family:"native.cruise",id:sent[2].id,error:"变更冲突"})
    await rejected(stale,/变更冲突/)
    const wrong=requestCruise(active,"off","",ctrl.signal)
    emit({...receipt,id:sent[3].id})
    await rejected(wrong,/未确认/)
    const direct=requestCruise(off,"browser","我了解风险",ctrl.signal)
    emit({...active,type:receipt.type,id:sent[4].id})
    await rejected(direct,/未确认/)
    const staleReceipt=requestCruise(active,"off","",ctrl.signal)
    emit({...off,revision:active.revision,type:receipt.type,id:sent[5].id})
    await rejected(staleReceipt,/未确认/)
    const scoped = {...active, sites:["https://original.test"]}
    for (const replacement of ["https://new.test", ""]) {
      const upgrade = requestCruise(scoped,"full","我了解风险",ctrl.signal,replacement)
      const frame = sent.at(-1)
      assert.deepEqual(frame.sites, replacement ? [replacement] : undefined)
      const review = {...scoped, pending:"full", revision:crypto.randomUUID()}
      emit({...review, type:receipt.type, id:frame.id})
      assert.deepEqual(await upgrade,review)
      assert.deepEqual(scoped.sites, ["https://original.test"])
    }
    const unload=requestCruise(active,"off","",ctrl.signal)
    ctrl.abort()
    await rejected(unload,/取消/)
    assert.equal(listeners.size,0)
  } finally {
    ctrl.abort()
    ;(globalThis as any).chrome=original
  }
})
