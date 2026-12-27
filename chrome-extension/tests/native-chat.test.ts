import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import ts from "typescript"
import { forwardNativeChat } from "../src/background/native-chat"
import { workspaceSenderAllowed } from "../src/background/workspace-sender"
import { NativeChatConnection } from "../src/sidepanel/components/NativeChatConnection"
import { agentReducer, initialState } from "../src/sidepanel/store/agentStore"
import { nativeChatLabels, readNativeChat, type NativeChatState } from "../src/sidepanel/utils/native-chat"
import { requestNativeChat } from "../src/sidepanel/utils/native-chat-request"
import { normalizeConfig } from "../src/sidepanel/utils/normalize-config"
import { mountPanel } from "./helpers/mount-sidepanel"

const remote: NativeChatState = { protocol: "responses", model_name: "remote", authorized: true, ready: true }
const protocols = ["local", "openai", "responses", "anthropic", "gemini"] as const

test("native chat is a session snapshot, never an editable or persisted local task preference", () => {
  const chat = readNativeChat({ ...remote, api_key: "secret", base_url: "https://private.invalid" })
  assert.deepEqual(chat, remote)
  for (const invalid of [{ protocol: "constructor" }, { protocol: "custom" }, { model_name: "" }, { model_name: "a\nb" },
    { authorized: "true" }, { ready: false }]) assert.equal(readNativeChat({ ...remote, ...invalid }), undefined)
  const config = normalizeConfig({
    native_approval_policy: "manual", native_chat: remote,
    llm: { protocol: "openai", model_name: "local-default", reasoning_effort: "low" },
  })
  const snapshot = { type: "SET_CONFIG_SNAPSHOT", config, revision: "host:7", nativeChat: chat } as const
  let state = agentReducer({ ...initialState, configHydratedFromCompanion: true }, snapshot)
  state = agentReducer(state, { type: "EDIT_SETTINGS_DRAFT", config: { reasoning_effort: "high" } })
  assert.deepEqual(state.nativeChat, remote)
  assert.equal(state.config.model_name, "local-default")
  assert.doesNotMatch(JSON.stringify(state.settingsDraft), /native_chat|responses|remote/)
  state = agentReducer(state, { ...snapshot, nativeChat: { ...remote, authorized: false } })
  assert.equal(state.nativeChat?.authorized, false)
  assert.equal(state.settingsDraft?.value.reasoning_effort, "high")
  assert.equal(agentReducer(state, { ...snapshot, revision: "host:6" }).nativeChat?.authorized, false)
  assert.equal(agentReducer(state, { ...snapshot, revision: "other:1" }).nativeChat, undefined)
  assert.equal(agentReducer(state, { ...snapshot, nativeChat: undefined }).nativeChat, undefined)
  assert.equal(agentReducer(state, { ...snapshot, config: {} }).nativeChat, undefined)
  assert.equal(agentReducer(state, { type: "SET_CONNECTION", state: "disconnected" }).nativeChat, undefined)
  assert.equal(agentReducer(state, { type: "OBSERVE_CODING_HISTORY_CONNECTION", state: "connecting" }).nativeChat, undefined)
})

test("model page offers five protocols, distinguishes an active connection from a pending grant or old desktop", () => {
  const render = (chat?: NativeChatState, connected = true) => renderToStaticMarkup(
    React.createElement(NativeChatConnection, { active: true, connected, chat }))
  for (const protocol of protocols) {
    const html = render({ ...remote, protocol })
    for (const label of Object.values(nativeChatLabels)) assert.ok(html.includes(label))
    assert.match(html, new RegExp('value="' + protocol + '" selected'))
    assert.match(html, /测试当前连接/)
    assert.match(html, /选择协议不会切换当前连接.*在桌面端配置/)
    if (protocol !== "local") assert.match(html, /另行允许远程网页阅读或浏览器交互.*点击和输入.*逐次确认.*自动操作仅限本机模型/)
    assert.doesNotMatch(html, /type="password"|api_key|base_url/)
  }
  const pending = render({ ...remote, authorized: false })
  assert.match(pending, /待授权.*前往桌面端授权/)
  assert.doesNotMatch(pending, /测试当前连接/)
  assert.match(render({ ...remote, model_name: "", ready: false, authorized: false }), /待配置/)
  const legacy = render()
  assert.match(legacy, /更新桌面端/)
  assert.match(legacy, /cm-native-chat-configure"[^>]*disabled/)
  assert.doesNotMatch(legacy, /测试当前连接/)
  assert.doesNotMatch(render(remote, false), /测试当前连接|>可用<|>remote</)
})

test("actual service worker only relays explicit paired panel requests and never forwards an override", () => {
  const file = "src/background/index.ts"
  const source = ts.createSourceFile(file, readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true)
  const handler = source.statements.find(node => ts.isFunctionDeclaration(node) && node.name?.text === "handleRuntimeMessage")
  if (!handler) throw new Error("missing service worker router")
  const js = ts.transpileModule(handler.getText(source) + "\nreturn handleRuntimeMessage", {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  }).outputText
  const id = "fixture", origin = "chrome-extension://" + id
  let native = true
  const sent: unknown[] = []
  const router = new Function("wsClient", "chrome", "forwardNativeChat", "workspaceSenderAllowed", js)(
    { isNativeDesktop: () => native, getState: () => "connected", send: (frame: unknown) => { sent.push(frame); return true } },
    { runtime: { id } }, forwardNativeChat, workspaceSenderAllowed)
  function route(frame: unknown, url = origin + "/sidepanel.html", frameId = 0) {
    let ok = false
    router(frame, (response: { ok: boolean }) => { ok = response.ok }, { id, url, frameId })
    return ok
  }
  const open = { type: "native.chat.configure", id: "native-chat-open-a", user_gesture: true, protocol: "gemini" }
  const probe = { type: "config.test", id: "native-chat-test-a", user_gesture: true }
  for (const protocol of protocols) assert.equal(route({ ...open, protocol }), true)
  assert.equal(route(probe, origin + "/tabs/workspace.html?view=chat"), true)
  for (const message of [open, probe]) {
    assert.equal(route(message, "https://outside.invalid"), false)
    assert.equal(route(message, origin + "/popup.html"), false)
    assert.equal(route(message, origin + "/sidepanel.html", 1), false)
    assert.equal(route({ ...message, user_gesture: false }), false)
    assert.equal(route({ ...message, id: "wrong" }), false)
    assert.equal(route({ ...message, llmOverride: { api_key: "secret" } }), false)
  }
  assert.equal(route({ ...open, protocol: "constructor" }), false)
  native = false
  assert.equal(route(open), false)
  assert.equal(route(probe), false)
  assert.deepEqual(sent, [...protocols.map(protocol => ({ ...open, protocol })), { type: "config.test", id: probe.id }])
})

test("a worker ACK, unrelated sender or mismatched reply cannot confirm opening or prove a successful connection", async () => {
  const original = (globalThis as any).chrome
  const sent: any[] = []
  const listeners = new Set<(frame: any, sender: any) => void>()
  const emit = (frame: any, sender: any = { id: "fixture" }) => listeners.forEach(listener => listener(frame, sender))
  const controller = new AbortController()
  const fails = (pending: Promise<string>, reason: RegExp) =>
    pending.then(() => assert.fail("expected a rejection"), error => assert.match(error.message, reason))
  ;(globalThis as any).chrome = { runtime: {
    id: "fixture", sendMessage: async (frame: unknown) => { sent.push(frame); return { ok: true } },
    onMessage: { addListener: listeners.add.bind(listeners), removeListener: listeners.delete.bind(listeners) },
  } }
  try {
    const opening = requestNativeChat({ action: "open", protocol: "gemini" }, controller.signal)
    const { id } = sent[0]
    assert.deepEqual(sent[0], { type: "native.chat.configure", protocol: "gemini", id, user_gesture: true })
    const receipt = { type: "native.chat.opened", id, protocol: "gemini" }
    await Promise.resolve()
    emit(receipt, { id: "fixture", tab: {} })
    emit(receipt, { id: "foreign" })
    emit({ ...receipt, protocol: "responses" })
    emit({ ...receipt, id: "other" })
    assert.equal(listeners.size, 1)
    emit(receipt)
    assert.match(await opening, /已打开/)
    await fails(requestNativeChat({ action: "test", chat: { ...remote, authorized: false } }, controller.signal), /授权/)
    const testModel = () => requestNativeChat({ action: "test", chat: remote }, controller.signal)
    const first = testModel()
    const testId = sent[1].id
    assert.deepEqual(sent[1], { type: "config.test", id: testId, user_gesture: true })
    emit({ type: "config.testResult", id: testId, ok: true, model_name: "stale" })
    await fails(first, /无法确认/)
    const second = testModel()
    emit({ type: "config.testResult", id: testId, ok: true, model_name: "remote" })
    assert.equal(listeners.size, 1)
    emit({ type: "config.testResult", id: sent[2].id, ok: true, model_name: "remote" })
    assert.match(await second, /连接成功/)
    const third = testModel()
    controller.abort()
    await fails(third, /已取消/)
    assert.equal(listeners.size, 0)
  } finally {
    controller.abort()
    ;(globalThis as any).chrome = original
  }
})

async function chatRouter(native = true) {
  const file = "src/background/index.ts"
  const raw = readFileSync(file, "utf8")
  const source = ts.createSourceFile(file, raw, ts.ScriptTarget.Latest, true)
  const handler = source.statements.find(
    (node) => ts.isFunctionDeclaration(node) && node.name?.text === "handleRuntimeMessage",
  )
  const registerFn = source.statements.find(
    (node) => ts.isFunctionDeclaration(node) && node.name?.text === "registerDeferredThreadOp",
  )
  const abortFn = source.statements.find(
    (node) => ts.isFunctionDeclaration(node) && node.name?.text === "abortDeferredThreadOps",
  )
  if (!handler || !registerFn || !abortFn) throw new Error("missing service worker chat.send/abort handler")
  const js = ts.transpileModule(
    `const activeDeferredOpsByThread = new Map();\n${registerFn.getText(source)}\n${abortFn.getText(source)}\n${handler.getText(source)}\nreturn handleRuntimeMessage`,
    { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } },
  ).outputText
  const { buildChatWireFrame, buildChatSendErrorFrame } = await import(
    "../src/sidepanel/utils/draft-provenance"
  )
  const { newTempUserMessageId } = await import("../src/utils/temp-message-id")
  const { refersToCurrentPage } = await import("../src/utils/web-request")
  const { withHostnameBudget } = await import("../src/background/active-tab-hostname")
  const sent: any[] = []
  const broadcasts: any[] = []
  let resolvePin!: (v: string | undefined) => void
  const pinPromise = new Promise<string | undefined>((r) => {
    resolvePin = r
  })
  const id = "fixture"
  const sender = { id, url: `chrome-extension://${id}/sidepanel.html`, frameId: 0 }
  const router = new Function(
    "wsClient",
    "chrome",
    "workspaceSenderAllowed",
    "taskWindows",
    "buildChatWireFrame",
    "buildChatSendErrorFrame",
    "newTempUserMessageId",
    "refersToCurrentPage",
    "withHostnameBudget",
    "pinCurrentPage",
    js,
  )(
    {
      isNativeDesktop: () => native,
      supportsChatContext: () => true,
      supportsTaskWindows: () => false,
      supportsConfirmEach: () => native,
      getState: () => "connected",
      desktopBrowserConnectionCurrent: () => () => true,
      send: (frame: any) => {
        sent.push(frame)
        return true
      },
    },
    { runtime: { id, sendMessage: async (frame: object) => { broadcasts.push(frame) } } },
    workspaceSenderAllowed,
    { finish: () => {} },
    buildChatWireFrame,
    buildChatSendErrorFrame,
    newTempUserMessageId,
    refersToCurrentPage,
    withHostnameBudget,
    () => pinPromise,
  )
  return { sent, broadcasts, sender, router, resolvePin }
}

test("native rejected chat.create restores only the originating draft without a second optimistic echo", async () => {
  const threadId = "upgraded"
  const id = "upgraded_user_1798293690771_ksh6mr"
  const text = "继续桌面验收"
  const request = { type: "chat.send", threadId, message: text, clientMessageId: id, chat_context: { include_page: false } }
  const previous = { id:"old-question", thread_id:threadId, role:"user" as const, content:text, created_at:new Date().toISOString() }
  const first = agentReducer({ ...initialState, messages:[previous], activeThreadId: threadId, isProcessing: true, threadBusyById: { [threadId]: true } },
    { type: "ADD_MESSAGE", message: { id, thread_id: threadId, role: "user", content: text, created_at: new Date().toISOString() } })
  const pending = agentReducer(first,
    { type: "SET_PENDING_CHAT_SEND", send: { id, threadId, text, primary: true } })
  const { sent, broadcasts, router, sender } = await chatRouter()
  router({type:"chat.context.support"}, (reply:any) => assert.equal(reply.confirmEach,true), sender)
  router(request, (reply: unknown) => assert.deepEqual(reply, { ok: true }), sender)
  assert.equal(sent.length, 1)
  assert.equal(sent[0].type, "chat.create")
  assert.equal(sent[0].id, id)
  assert.equal(sent[0].clientMessageId, id)
  assert.equal(broadcasts.length, 0, "only the native host may announce accepted chat.user")
  for (const correlation of [{id:sent[0].id},{request_id:id},{id:"envelope",request_id:id}]) {
    const panel = mountPanel(pending)
    // A cached 2.6 worker echoed the temporary row and only sent clientMessageId.
    if ("request_id" in correlation) panel.receive({type:"chat.user",thread_id:threadId,message_id:id,content:text})
    panel.receive({ type: "chat.error", thread_id: sent[0].thread_id, ...correlation, request_type: sent[0].type,
      error: "旧版记录未标明来源，已暂停发送。", data: { error_code: "legacy_history_permission" } })
    assert.equal(panel.state().pendingChatSends[id], undefined)
    assert.equal(panel.state().composerRestores[0]?.text, text)
    assert.deepEqual(panel.state().messages.filter(m => m.role === "user").map(m=>m.id),[previous.id])
    assert.equal(panel.state().isProcessing, false)
    assert.ok(!panel.state().threadBusyById[threadId])
  }
  const legacy = await chatRouter(false)
  legacy.router(request, () => {}, legacy.sender)
  assert.equal(legacy.broadcasts.length, 1)
  assert.equal(legacy.broadcasts[0].type, "chat.user")
  assert.equal(legacy.broadcasts[0].message_id, id)
})

test("R40-P1-10: Stop during deferred pinCurrentPage cancels pending chat.create before sending", async () => {
  const { sent, sender, router, resolvePin } = await chatRouter()
  let sendReply: any = null
  router(
    {
      type: "chat.send",
      threadId: "t-r40-race",
      message: "总结当前页面内容",
      clientMessageId: "cid-r40-race",
    },
    (res: any) => {
      sendReply = res
    },
    sender,
  )
  let abortReply: any = null
  router(
    { type: "chat.abort", threadId: "t-r40-race" },
    (res: any) => {
      abortReply = res
    },
    sender,
  )
  assert.deepEqual(abortReply, { ok: true })
  // Now resolve the delayed pin lookup while WS is still connected!
  resolvePin("pin-live-key")
  await new Promise((r) => setTimeout(r, 30))
  assert.deepEqual(
    sent.map((f) => f.type),
    ["chat.abort"],
    "R40-P1-10: deferred chat.create MUST NOT be emitted after Stop",
  )
  assert.equal(sendReply?.ok, false)
  assert.equal(sendReply?.aborted, true)
})
