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
  revision:crypto.randomUUID(), expires_at:0, reason:"", grant_version:2, action_class_v2:true }
const active: NativeCruise = { ...off, tier:"browser", tools_enabled:true, remaining:297,
  expires_at:Date.now()+300000, revision:crypto.randomUUID(), sites:["https://example.org"] }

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
  let v2Cruise = true
  const sent:unknown[] = []
  const router = new Function("wsClient","chrome","forwardNativeCruise","workspaceSenderAllowed",js)(
    {isNativeDesktop:()=>native,supportsV2Cruise:()=>native && v2Cruise,send:(frame:unknown)=>{sent.push(frame);return true}},
    {runtime:{id}},forwardNativeCruise,workspaceSenderAllowed)
  const route = (frame:object, url=origin+"/sidepanel.html", frameId=0) => {
    let ok = false
    router(frame,(reply:{ok:boolean})=>{ok=reply.ok},{url,id,frameId})
    return ok
  }
  const get = {type:"native.cruise.get",id:"check"}
  const setNoSites = {type:"native.cruise.set",tier:"full_protocol",id:"ask-1",expected_revision:off.revision,
    user_gesture:true,confirmation_phrase:AUTOPILOT_ARM_PHRASE}
  const set = {...setNoSites,sites:["https://example.org"]}
  const stop = {type:set.type,tier:"off",id:"stop",expected_revision:active.revision,user_gesture:true}
  assert.ok(route(get))
  assert.equal(route(setNoSites),false,"unrestricted upgrade without sites MUST be rejected under §3.3C")
  assert.ok(route(set,origin+"/tabs/workspace.html?view=chat"))
  assert.ok(route(stop))
  const scoped={...set,sites:["https://example.org","https://second.test:8443"]}
  assert.ok(route(scoped))
  assert.deepEqual(readNativeCruise({...active,sites:scoped.sites})?.sites,scoped.sites)
  assert.equal(readNativeCruise({...active,sites:[]}),undefined,"active cruise with empty sites MUST be rejected")
  for(const sites of [[],["https://*.example.org"],["https://example.org/x"],["http://test.com"],["https://a@b.org"],["https://example.org","https://example.org"],null]) {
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
  // R7 P1-07-02: new extension connected to old v1 host (`supportsV2Cruise() === false`)
  // MUST block non-off upgrades while preserving `native.cruise.get` and `tier: "off"` revocation!
  v2Cruise=false
  assert.equal(route(set),false,"v1 host MUST NOT receive v2 cruise upgrades")
  assert.ok(route(get),"v1 host MUST retain native.cruise.get")
  assert.ok(route(stop),"v1 host MUST retain tier=off revocation")
  v2Cruise=true
  native=false
  assert.equal(route(set),false)
  assert.deepEqual(sent,[get,set,stop,scoped,get,stop])
})

test("R7 P1-07-02: new extension never offers v2 cruise guarantees or upgrades to a v1 host, while preserving revocation", async () => {
  const v1OffRaw = {
    tier: "off", pending: null, remaining: 0, tools_enabled: true, available: true,
    revision: crypto.randomUUID(), expires_at: 0, reason: "",
  }
  const v1ActiveRaw = {
    tier: "full", pending: null, remaining: 120, tools_enabled: true, available: true,
    revision: crypto.randomUUID(), expires_at: Date.now() + 60_000, reason: "",
  }
  const v1Off = readNativeCruise(v1OffRaw)!
  const v1Active = readNativeCruise(v1ActiveRaw)!
  assert.ok(v1Off && v1Active, "v1 cruise snapshots MUST remain readable for inspection and revocation")
  assert.equal(v1Off.available, false, "v1 host MUST disable upgrades")
  assert.equal(v1Off.action_class_v2, false)
  assert.equal(v1Active.available, false)
  assert.equal(v1Active.tier, "full")

  // Sidepanel UI MUST disable all upgrade slots and MUST NOT advertise v2 per-action guarantees for a v1 host.
  const htmlOff = renderToStaticMarkup(React.createElement(NativeCruiseControls, { status: v1Off, compact: false }))
  assert.match(htmlOff, /未协商 ActionClass v2/)
  assert.doesNotMatch(htmlOff, /悬停、双击、拖放、关闭标签仍逐次确认/)
  for (const tier of ["browser", "full", "full_protocol"] as const) {
    const tag = htmlOff.match(new RegExp(`settings-cruise-slot-${tier}"[^>]*`))![0]
    assert.ok(tag.includes("disabled"), `v1 host slot ${tier} MUST be disabled`)
  }
  // When an existing v1 grant is active, ONLY "每次确认" (`off`) MUST remain enabled;
  // every non-off tier (`browser`, `full`, `full_protocol`) MUST be disabled (`P2-08-01`)!
  const htmlActive = renderToStaticMarkup(React.createElement(NativeCruiseControls, { status: v1Active, compact: false }))
  const offTag = htmlActive.match(/settings-cruise-slot-off"[^>]*/)!
  assert.equal(offTag[0].includes("disabled"), false, "v1 host revocation slot MUST remain enabled")
  for (const tier of ["browser", "full", "full_protocol"] as const) {
    const tag = htmlActive.match(new RegExp(`settings-cruise-slot-${tier}"[^>]*`))![0]
    assert.ok(tag.includes("disabled"), `v1 host active non-off slot ${tier} MUST be disabled`)
  }

  // `requestCruise` MUST refuse upgrades on v1 snapshots, while allowing revocation (`tier: "off"`).
  const original = (globalThis as any).chrome
  const sent: any[] = []
  const listeners = new Set<(message: any, sender: any) => void>()
  const worker = { id: "fixture", url: "chrome-extension://fixture/background.js" }
  const ctrl = new AbortController()
  ;(globalThis as any).chrome = {
    runtime: {
      id: worker.id,
      getManifest: () => ({ background: { service_worker: "background.js" } }),
      getURL: (path: string) => "chrome-extension://fixture/" + path,
      sendMessage: async (message: unknown) => { sent.push(message); return { ok: true } },
      onMessage: { addListener: listeners.add.bind(listeners), removeListener: listeners.delete.bind(listeners) },
    },
  }
  try {
    await requestCruise(v1Off, "browser", AUTOPILOT_ARM_PHRASE, ctrl.signal, "https://example.org").then(
      () => assert.fail("expected v1 cruise upgrade rejection"),
      (err: Error) => assert.match(err.message, /ActionClass v2/),
    )
    assert.equal(sent.length, 0)
    const revoke = requestCruise(v1Active, "off", "", ctrl.signal)
    assert.equal(sent.length, 1)
    assert.equal(sent[0].tier, "off")
    const nextRev = crypto.randomUUID()
    listeners.forEach((l) => l({ ...v1OffRaw, type: "native.cruise.status", id: sent[0].id, revision: nextRev }, worker))
    const done = await revoke
    assert.equal(done.tier, "off")
    assert.equal(done.available, false)
  } finally {
    ctrl.abort()
    ;(globalThis as any).chrome = original
  }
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
    for (const phrase of ["","我了解","“我了解风险”"]) await rejected(requestCruise(off,"full",phrase,ctrl.signal,"https://example.org"), /短语/)
    await rejected(requestCruise(off,"full","我了解风险",ctrl.signal,""), /站点/)
    assert.equal(sent.length,0)
    const request=requestCruise(off,"full"," 我了解风险 ",ctrl.signal,"https://example.org")
    const id=sent[0].id
    assert.deepEqual(sent[0],{type:"native.cruise.set",id,tier:"full",user_gesture:true,
      expected_revision:off.revision,confirmation_phrase:AUTOPILOT_ARM_PHRASE,sites:["https://example.org"]})
    const pending={...off,pending:"full" as const,revision:crypto.randomUUID()}
    const receipt={...pending,type:"native.cruise.status",id}
    await Promise.resolve()
    for (const source of [{id:"other"},{id:"fixture",tab:{}},{id:"fixture",frameId:0},{id:"fixture",documentId:"page"},
      {id:"fixture",url:"chrome-extension://fixture/sidepanel.html"}]) emit(receipt,source)
    emit({...receipt,id:"other"})
    assert.equal(listeners.size,1)
    emit(receipt)
    assert.deepEqual(await request,pending)
    await rejected(requestCruise(pending,"full","我了解风险",ctrl.signal,"https://example.org"),/短语/)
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
    const direct=requestCruise(off,"browser","我了解风险",ctrl.signal,"https://example.org")
    emit({...active,type:receipt.type,id:sent[4].id})
    await rejected(direct,/未确认/)
    const staleReceipt=requestCruise(active,"off","",ctrl.signal)
    emit({...off,revision:active.revision,type:receipt.type,id:sent[5].id})
    await rejected(staleReceipt,/未确认/)
    const scoped = {...active, sites:["https://original.test"]}
    await rejected(requestCruise(scoped,"full","我了解风险",ctrl.signal,""), /站点/)
    const upgrade = requestCruise(scoped,"full","我了解风险",ctrl.signal,"https://new.test")
    const frame = sent.at(-1)
    assert.deepEqual(frame.sites, ["https://new.test"])
    const review = {...scoped, pending:"full", revision:crypto.randomUUID()}
    emit({...review, type:receipt.type, id:frame.id})
    assert.deepEqual(await upgrade,review)
    assert.deepEqual(scoped.sites, ["https://original.test"])
    const unload=requestCruise(active,"off","",ctrl.signal)
    ctrl.abort()
    await rejected(unload,/取消/)
    assert.equal(listeners.size,0)
  } finally {
    ctrl.abort()
    ;(globalThis as any).chrome=original
  }
})
