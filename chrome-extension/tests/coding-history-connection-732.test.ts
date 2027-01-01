/** Actual connection producer → hook → reducer → effect dependency controls; no browser. */
import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs"
import path from "node:path"
import vm from "node:vm"
import ts from "typescript"
import { createMiniRelay } from "../src/background/mini-actions"
import { createBriefRelay } from "../src/background/brief-relay"
import { createAcpWorkspaceRelay } from "../src/background/acp-workspace-relay"
import { createContextMatchRelay } from "../src/background/context-match"
import { createEnterpriseTrustRelay } from "../src/background/enterprise-trust"
import { createObsidianRelay } from "../src/background/obsidian"
import { agentReducer, initialState, selectCodingSession, type AgentState } from "../src/sidepanel/store/agentStore"

const repo = path.resolve(__dirname, "../..")
const files = { hook: "src/sidepanel/hooks/useWebSocket.ts", panel: "src/sidepanel/components/CodingAgentPanel.tsx", background: "src/background/index.ts" }
function syntax(file: string, ending = "\n") {
  const text = fs.readFileSync(path.join(repo, file), "utf8").replace(/\r\n/g, "\n").replace(/\n/g, ending)
  return ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, file.endsWith("tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS)
}
function exact(sf: ts.SourceFile, match: (n: ts.Node) => boolean) {
  const found: ts.Node[] = []; const visit = (n: ts.Node) => { if (match(n)) found.push(n); ts.forEachChild(n, visit) }; visit(sf)
  assert.equal(found.length, 1); return found[0].getText(sf)
}
function compile(code: string, globals: Record<string, unknown> = {}) {
  const exports: any = {}, result = ts.transpileModule(code, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS }, reportDiagnostics: true })
  assert.equal(result.diagnostics?.length, 0)
  vm.runInNewContext(result.outputText, { exports, TextEncoder, Date, Map, Set, ...globals }); return exports
}
const event = { session_id: "one", thread_id: "owner", agent_id: "owned", mode: "review_readonly", state: "running", created_at: "2026-10-21T00:00:00.000Z" }
// Wire fixtures exercise the real extension parser and reducer without starting a host.
function sessionRows(live: boolean) {
  const { state, ...identity } = event
  return { status: "ok", rows: [{
    ...identity, observed_state: state, updated_at: event.created_at,
    history_status: live ? state : "interrupted", source: live ? "live" : "history",
  }] }
}
function fixture(ending = "\n", flags: { open?: boolean; enabled?: boolean } = {}) {
  let state = agentReducer(agentReducer(initialState, { type: "SET_ACTIVE_THREAD", threadId: "owner" }), { type: "SET_CONNECTION", state: "connected" })
  state = agentReducer(state, { type: "ACP_SESSION_EVENT", event })
  const dispatch = (a: any) => { state = agentReducer(state, a) }, wire: any[] = []; let dependencies: unknown[] | undefined, sequence = 0, nativeDisconnects = 0, visualDisconnects = 0, pictureDisconnects = 0
  const hook = syntax(files.hook, ending), panel = syntax(files.panel, ending), background = syntax(files.background, ending)
  const branch = exact(hook, n => ts.isIfStatement(n) && n.expression.getText(hook) === 'msg.type === "thread.mutation.connection"')
  const effect = exact(panel, n => ts.isExpressionStatement(n) && ts.isCallExpression(n.expression) && n.expression.expression.getText(panel) === "useEffect" && n.getText(panel).includes('type: "acp.sessions.list"'))
  const context = { dispatch, initializedRef: { current:true }, workspaceHintsRef: { current: { select() {}, observe() {}, view() { return null } } }, activeThreadRef: { current: "owner" }, workspaceHintSelectionRef: { current: 1 }, clearCodingOperationFeedback() {} }
  const route = compile(`export function consume(msg){${branch}}`, context).consume
  const notesRelay = createObsidianRelay()
  const enterpriseTrust = createEnterpriseTrustRelay()
  const producer = exact(background, n => ts.isFunctionDeclaration(n) && n.name?.text === "handleStateChange")
  const emit = compile(`export ${producer}`, { updateBadge() {}, discardDownloads() {}, discardPictures() { pictureDisconnects++ }, notesRelay, enterpriseTrust, briefRelay: createBriefRelay(), acpWorkspaceRelay:createAcpWorkspaceRelay(), contextMatches: createContextMatchRelay(), miniRelay: createMiniRelay(), meetingVisualRelay: { disconnect() { visualDisconnects++ } }, cockpitNativeRelay: { disconnect() { nativeDisconnects++ } }, chrome: { runtime: { sendMessage(message: unknown) { route(message); return Promise.resolve() } } }, scheduleDisconnectNotification() {}, clearGraphRequests() {}, cancelDisconnectNotification() {}, clearDisconnectedNotification() {}, wsClient: { send() {} } }).handleStateChange
  const render = () => compile(`export function install(){${effect}}`, { state, uncertainId: undefined, open: flags.open !== false, threadId: "owner", storeAcpEnabled: flags.enabled !== false, session: selectCodingSession(state), dispatch,
    crypto: { randomUUID: () => `connection-${++sequence}` }, chrome: { runtime: { lastError: undefined, sendMessage(message: unknown, done: () => void) { wire.push(message); done() } } },
    useEffect(fn: () => void, next: unknown[]) { if (!dependencies || next.some((value, i) => !Object.is(value, dependencies![i]))) { dependencies = next; fn() } },
  }).install()
  const deliver = async (index: number, live = false, patch: Record<string, unknown> = {}) => {
    const frame = wire[index], result = sessionRows(live)
    dispatch({ type: "ACP_HISTORY_RESULT", message: { type: "acp.sessions.list_result", thread_id: frame.thread_id, request_id: frame.request_id, ...result, ...patch } })
  }
  return { get state() { return state }, get nativeDisconnects() { return nativeDisconnects }, get visualDisconnects() { return visualDisconnects }, get pictureDisconnects() { return pictureDisconnects }, notesRelay, enterpriseTrust, wire, route, emit, render, dispatch, deliver }
}

test("ACP workspace relay uses the browser window, isolates replies across windows and discards late paths", async () => {
  const relay = createAcpWorkspaceRelay()
  const sender = (windowId:number) => ({id:"id",url:"chrome-extension://id/sidepanel.html",
    tab:{windowId,incognito:true}} as chrome.runtime.MessageSender)
  const sent:any[]=[], a:any[]=[], b:any[]=[]
  const client = {getState:()=>"connected",isNativeDesktop:()=>true,desktopBrowserConnectionCurrent:()=>()=>true,
    send:(msg:object)=>{sent.push(msg); return true}}
  const ask = {type:"acp.sessions.list",request_id:"same",thread_id:"owner",include_current_workspace:true}
  assert.ok(relay.forward(ask,sender(1),"id",client,r=>a.push(r)))
  assert.ok(relay.forward(ask,sender(2),"id",client,r=>b.push(r)))
  await Promise.resolve()
  assert.deepEqual(sent.map(m=>m.acp_window_id),[1,2])
  assert.notStrictEqual(sent[0].request_id,sent[1].request_id)
  assert.ok(relay.receive({...sent[1],type:"acp.sessions.list_result",current_workspace:null}))
  assert.equal(a.length,0)
  assert.ok(relay.receive({...sent[0],type:"acp.sessions.list_result",current_workspace:"/private"}))
  assert.equal(a[0].current_workspace,"/private")
  assert.equal(a[0].request_id,"same")
  assert.equal(b[0].current_workspace,null)
  assert.ok(relay.forward({...ask,type:"workspace.pick"},sender(2),"id",client,r=>b.push(r)))
  await Promise.resolve()
  relay.disconnect()
  assert.ok(relay.receive({...sent[2],type:"workspace.pick_result",path:"/private",bound:true}))
  assert.ok(!JSON.stringify(b).includes("/private"))
  assert.equal(relay.forward(ask,{...sender(1),url:"https://example.org"},"id",client,()=>{}),false)
  assert.ok(relay.forward({...ask,acp_window_id:77},sender(1),"id",client,r=>b.push(r)))
  await Promise.resolve()
  assert.equal(sent.length,3)
  const side = createAcpWorkspaceRelay(async()=>-1)
  const panel = {id:"id",url:"chrome-extension://id/sidepanel.html",frameId:0}
  assert.ok(side.forward({...ask,acp_window_id:77},panel,"id",client,r=>a.push(r)))
  assert.ok(side.forward({...ask,acp_window_id:77},{...panel,url:"chrome-extension://id/tabs/workspace.html"},"id",client,r=>b.push(r)))
  await Promise.resolve()
  assert.equal(sent.length,4)
  assert.equal(sent[3].acp_window_id,77)
  side.disconnect()
})

test("#732 management connection observations preserve chat, while the existing status action still clears disconnected work", async () => {
  const f = fixture(); f.render(); await f.deliver(0, true)
  f.dispatch({ type: "SET_THREAD_BUSY", threadId: "owner", busy: true })
  f.dispatch({ type: "SET_PROCESSING", isProcessing: true })
  f.dispatch({ type: "RECEIVE_THREAD_STREAM", threadId: "owner", event: { type: "chat.token", content: "owned chat stream" } })
  f.dispatch({ type: "RECEIVE_THREAD_STREAM", threadId: "owner", event: { type: "chat.reasoning", content: "owned chat reasoning", retrying: false } })
  const chat = () => JSON.stringify({ busy: f.state.threadBusyById, processing: f.state.isProcessing,
    content: f.state.streamingContent, reasoning: f.state.streamingReasoning, messages: f.state.messages })
  const before = chat(), revision = f.state.codingHistoryConnectionRevision
  f.emit("disconnected")
  assert.equal(chat(), before, "management broadcast must not clear unrelated chat activity")
  assert.equal(f.state.codingHistory, null)
  assert.equal(f.state.codingHistoryConnectionRevision, revision + 1)
  f.emit("connected"); f.render(); assert.equal(f.wire.length, 2)
  f.dispatch({ type: "SET_CONNECTION", state: "disconnected" })
  assert.equal(f.state.isProcessing, false); assert.deepEqual(f.state.threadBusyById, {})
  assert.equal(f.state.streamingContent, ""); assert.equal(f.state.streamingReasoning, "")
})

test("#732 actual rapid connection broadcasts invalidate live history between polls (LF/CRLF)", async () => {
  for (const ending of ["\n", "\r\n"]) {
    const f = fixture(ending); f.render(); await f.deliver(0, true)
    f.emit("disconnected"); assert.equal(f.state.connectionState, "disconnected"); assert.equal(f.state.codingHistory, null)
    f.render(); assert.equal(f.wire.length, 1)
    f.emit("connected"); f.render(); assert.equal(f.wire.length, 2)
    await f.deliver(1); assert.equal(f.state.codingHistory?.rows[0].history_status, "interrupted"); assert.equal(selectCodingSession(f.state), null)
  }
})
test("#732 one-batch disconnect/reconnect refreshes the actual panel effect despite final connected label", async () => {
  const f = fixture(); f.render(); await f.deliver(0, true)
  f.emit("disconnected"); f.emit("connected"); f.render(); assert.equal(f.wire.length, 2)
  const pending = f.state; await f.deliver(0); assert.equal(f.state, pending)
  await f.deliver(1); assert.equal(selectCodingSession(f.state), null)
  f.render(); await f.deliver(2); f.render(); assert.equal(f.wire.length, 3, "retirement follow-up settles, no requestId dependency loop")
})
test("#732 connecting loss and duplicate/unknown observations cannot loop or read while unconnected", () => {
  const f = fixture(); f.render(); f.emit("connecting"); f.render(); assert.equal(f.wire.length, 1); assert.equal(f.state.codingHistory, null)
  f.emit("connecting"); f.render(); assert.equal(f.wire.length, 1)
  f.emit("connected"); f.render(); assert.equal(f.wire.length, 2)
  f.emit("connected"); f.render(); assert.equal(f.wire.length, 2)
  const old = f.state
  f.route({ type: "thread.mutation.connection", state: "unknown" }); f.render(); assert.equal(f.state.connectionState, "connected"); assert.equal(f.wire.length, 2)
  assert.equal(agentReducer(old, { type: "SET_CONNECTION", state: "unknown" } as any), old)
})
test("#732 loss invalidates a pending old reply, while a fresh runtime event wins over the current history reply", async () => {
  const f = fixture(); f.render(); f.emit("disconnected"); f.emit("connected"); f.render()
  const pending = f.state; await f.deliver(0); assert.equal(f.state, pending)
  f.dispatch({ type: "ACP_SESSION_EVENT", event }); const current = selectCodingSession(f.state)
  await f.deliver(1); assert.equal(selectCodingSession(f.state), current); assert.equal(f.state.codingHistory?.rows[0].history_status, "interrupted")
})
test("#732 current history refresh preserves owner/request/selection guards", async () => {
  for (const mode of ["owner", "request", "selection"] as const) {
    const f = fixture(); f.render(); f.emit("disconnected"); f.emit("connected"); f.render()
    if (mode === "selection") { f.dispatch({ type: "SET_ACTIVE_THREAD", threadId: "other" }); f.dispatch({ type: "SET_ACTIVE_THREAD", threadId: "owner" }) }
    const before = f.state
    await f.deliver(1, false, mode === "owner" ? { thread_id: "foreign" } : mode === "request" ? { request_id: "history:old" } : {})
    assert.equal(f.state, before); assert.equal(selectCodingSession(f.state)?.state, "running")
  }
})
test("#732 connection observations cannot enable history for closed/disabled/foreign panels", () => {
  for (const mode of ["closed", "disabled", "foreign"] as const) {
    const f = fixture("\n", { open: mode !== "closed", enabled: mode !== "disabled" })
    if (mode === "foreign") f.dispatch({ type: "SET_ACTIVE_THREAD", threadId: "other" })
    f.render(); f.emit("disconnected"); f.emit("connected"); f.render(); assert.equal(f.wire.length, 0)
  }
})
test("#732 ordinary explicit polling transition still refreshes history; duplicate labels do not", () => {
  const f = fixture(); f.render(); f.dispatch({ type: "SET_CONNECTION", state: "disconnected" }); f.render()
  f.dispatch({ type: "SET_CONNECTION", state: "connected" }); f.render(); assert.equal(f.wire.length, 2)
  f.dispatch({ type: "SET_CONNECTION", state: "connected" }); f.render(); assert.equal(f.wire.length, 2)
})

// The actual background connection producer notifies independent relays.
// This inert required binding keeps the history fixture honest without starting
// the native host or replacing either consumer's production behavior.
test("#732/#723 actual connection producer notifies native relay only on disconnect", () => {
  for (const ending of ["\n", "\r\n"]) {
    const f = fixture(ending)
    f.emit("connected"); f.emit("connecting"); assert.equal(f.nativeDisconnects, 0)
    f.emit("disconnected"); assert.equal(f.nativeDisconnects, 1)
    f.emit("connected"); assert.equal(f.nativeDisconnects, 1)
    f.emit("disconnected"); assert.equal(f.nativeDisconnects, 2)
    assert.equal(f.visualDisconnects, 2)
    assert.equal(f.pictureDisconnects, 2)
  }
})
test("#1095 connection producer invalidates enterprise receipts on disconnect", () => {
  for (const ending of ["\n", "\r\n"]) {
    const f = fixture(ending)
    const frames:any[] = [], replies:any[] = []
    try {
      assert.equal(f.enterpriseTrust.forward({type:"enterprise.session_trust.revoke",thread_id:"first"},
        {id:"fixture",frameId:0,url:"chrome-extension://fixture/sidepanel.html"}, "fixture",
        {getState:()=>"connected",isNativeDesktop:()=>false,desktopBrowserConnectionCurrent:()=>()=>true,
          send(msg){frames.push(msg);return true}},reply=>replies.push(reply)),true)
      f.emit("connected"); f.emit("connecting")
      assert.equal(replies.length,0)
      f.emit("disconnected"); f.emit("connected")
      assert.equal(replies.length,1)
      assert.equal(replies[0].ok,false)
      assert.equal(f.enterpriseTrust.receive({type:"enterprise.session_trust.revoked",id:frames[0].id,
        family:"all",trust_key:"thread:first"}),true)
      assert.equal(replies.length,1)
    } finally {
      f.enterpriseTrust.disconnect()
    }
  }
})
test("#1095 connection producer cancels a pending private note and discards its reply after reconnect", () => {
  for (const ending of ["\n", "\r\n"]) {
    const f = fixture(ending)
    try {
      const wire: any[] = [], replies: any[] = []
      assert.equal(f.notesRelay.forward({type: "thread.export_obsidian", thread_id: "owner", user_gesture: true},
        {id: "fixture", frameId: 0, url: "chrome-extension://fixture/sidepanel.html"}, "fixture",
        {getState: () => "connected", desktopBrowserConnectionCurrent: () => () => true, send(m) {wire.push(m); return true}},
        reply => replies.push(reply)), true)
      f.emit("connected")
      assert.equal(replies.length, 0)
      f.emit("disconnected")
      assert.equal(replies.length, 1)
      assert.equal(replies[0].ok, false)
      f.emit("connected")
      assert.equal(f.notesRelay.receive({type: "thread.exported_obsidian", native: true, ok: true, thread_id: "owner", id: wire[0].id}), true)
      assert.equal(replies.length, 1)
    } finally { f.notesRelay.disconnect() }
  }
})
