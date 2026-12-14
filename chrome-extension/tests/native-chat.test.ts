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
    if (protocol !== "local") assert.match(html, /远程网页阅读需另行授权并逐次确认.*自动操作仅限本机模型/)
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
