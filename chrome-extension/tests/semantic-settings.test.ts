import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs"
import path from "node:path"
import vm from "node:vm"
import ts from "typescript"
import * as jsxRuntime from "react/jsx-runtime"
import * as icons from "../src/sidepanel/ui/icons"
import { requestSemanticSettings } from "../src/sidepanel/utils/semantic-settings"
import * as settingsIntent from "../src/sidepanel/utils/settings-intent"
import { localSettingsIntent } from "../src/sidepanel/utils/settings-intent"

test("local settings instructions distinguish display, search, and model effort", () => {
  assert.deepEqual(localSettingsIntent("把思考过程收起来"), { type: "reasoning_display", mode: "always_collapsed" })
  assert.deepEqual(localSettingsIntent("思考过程在哪"), { type: "search", destination: "input-display", label: "思考过程显示" })
  assert.equal(localSettingsIntent("把思考强度调低"), null)
  assert.equal(localSettingsIntent("把思考过程收起来，再切换到模型 A"), null)
  assert.equal(localSettingsIntent("不要把思考过程收起来"), null)
  assert.deepEqual(localSettingsIntent("这次对话别自动带不相关的知识"), { type: "manual_knowledge" })
  assert.equal(localSettingsIntent("别自动带知识，然后换模型"), null)
})

/** Executes the actual component with controlled hooks; no browser or model call. */
function harness() {
  const source = fs.readFileSync(path.resolve(process.cwd(), "src/sidepanel/components/SettingsIntentBar.tsx"), "utf8")
  const cells: any[] = [], calls: any[] = [], intents: any[] = [], recognizers: any[] = [], effects: any[] = []
  let cursor = 0, effectCursor = 0
  const react = {
    useState(initial: any) { const slot = cursor++; if (!(slot in cells)) cells[slot] = initial; return [cells[slot], (value: any) => { cells[slot] = typeof value === "function" ? value(cells[slot]) : value }] },
    useRef(initial: any) { const slot = cursor++; if (!(slot in cells)) cells[slot] = { current: initial }; return cells[slot] },
    useCallback(fn: any) { return fn },
    useEffect(effect: () => any, deps: any[]) { const slot = effectCursor++, old = effects[slot]; if (!old || deps.some((v, i) => v !== old.deps[i])) { old?.cleanup?.(); effects[slot] = { deps, cleanup: effect() } } },
  }
  class Recognition { onresult: any; onend: any; onerror: any; start() { recognizers.push(this) }; stop() { this.onend?.() }; abort() {} }
  const change = (id: string, settingId: string) => ({ id, settingId, label: settingId, before: true, after: false, reason: "减少干扰", scope: "companion", section: "integrations", prerequisites: [] })
  const proposal = { id: "controlled", expiresAt: Date.now() + 300000, intent: "减少干扰", candidates: [
    { id: "first", title: "减少建议", reason: "按需打开", tradeoffs: "自行打开", changes: [change("one", "coding.autoSuggest")] },
    { id: "second", title: "减少额外历史", reason: "减少保留", tradeoffs: "不再归档", changes: [change("one", "history.fullToolHistory"), change("two", "history.backgroundDigest")] },
  ] }
  const exports: any = {}
  vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX } }).outputText, {
    exports, AbortController,
    require(id: string) {
      if (id === "react") return react
      if (id === "react/jsx-runtime") return jsxRuntime
      if (id === "../utils/settings-intent") return settingsIntent
      if (id === "../utils/semantic-settings") return { semanticValue: String, requestSemanticSettings: async (type: string, fields: any) => { calls.push({ type, fields }); return type.endsWith("propose") ? { proposal } : { items: [] } } }
      if (id === "../voice/detect") return { getSpeechRecognitionCtor: () => Recognition, VOICE_DEFAULT_LANG: "zh-CN" }
      if (id === "../ui/icons") return icons
      if (id === "../ui/tokens") return { tokens: {} }
      throw Error(id)
    },
  }, { timeout: 1000 })
  const render = (active = true) => { cursor = 0; effectCursor = 0; return exports.SettingsIntentBar({ active, onOpenSection: (id: string) => intents.push(id), onIntent: (intent: any) => { intents.push(intent); return "已打开" } }) }
  const rows = (node: any): any[] => !node || typeof node !== "object" ? [] : Array.isArray(node) ? node.flatMap(rows) : [node, ...rows(node.props?.children)]
  return { calls, intents, recognizers, render, rows, find: (ui: any, predicate: (node: any) => boolean) => { const found = rows(ui).filter(predicate); assert.equal(found.length, 1); return found[0] } }
}
test("settings search stays compact until typing and only offers model suggestions for unmatched goals", () => {
  const f = harness()
  const fill = (value: string) => f.find(f.render(), n => n.type === "input").props.onChange({ target: { value } })
  f.find(f.render(), n => n.type === icons.IconSearch)
  assert.equal(f.find(f.render(), n => n.type === "button").props.children.type, icons.IconMic)
  fill("少打扰我")
  assert.match(navigationText(f.render()), /生成候选.*当前模型.*请勿输入密钥/)
  fill("Gemini")
  assert.match(navigationText(f.render()), /本地匹配/)
  assert.doesNotMatch(navigationText(f.render()), /生成候选/)
  fill("   ")
  assert.equal(f.rows(f.render()).filter(n => n.type === "button").length, 1)
  assert.equal(f.calls.length, 0)
})
test("protocols, permissions, pairing and task aliases navigate directly without invoking AI", () => {
  const f = harness()
  const field = () => f.find(f.render(), n => n.type === "input" && n.props.type === "text").props
  const groups = {
    "model-chat": ["打开 Gemini", "google gemini", "Responses", "OpenAI Responses API", "Chat Completions", "Anthropic Messages", "本机服务", "API Key", "服务地址"],
    "privacy-autonomy": ["启动应用", "逐次确认", "每次确认", "应用授权", "运行自主度", "操作权限"],
    "input-dictation": ["语音输入"],
    "tools-desktop": ["管理应用清单"],
    "tools-mcp": ["MCP 服务", "MCP 连接", "出站 MCP 授权"],
    "connection-pairing": ["配对码", "配对 Companion"],
    "model-translation": ["截图翻译"],
    "model-activity": ["截图抽取待办", "截图提取待办"],
  }
  for (const [page, queries] of Object.entries(groups)) {
    for (const query of queries) {
      field().onChange({ target: { value: query } })
      field().onKeyDown({ key: "Enter", nativeEvent: {}, preventDefault() {} })
      assert.deepEqual(f.intents.splice(0), [page], query)
    }
  }
  assert.equal(f.calls.length, 0)
})
test("#1092 local suggestions, IME and Enter never request semantic changes", () => {
  const f = harness()
  const field = () => f.find(f.render(), n => n.type === "input" && n.props.type === "text").props
  const fill = (value: string) => field().onChange({ target: { value } })
  const enter = (nativeEvent = {}) => field().onKeyDown({ key: "Enter", nativeEvent, preventDefault() {} })
  fill("会议转")
  const item = f.find(f.render(), n => n.props?.["data-settings-match"] === "model-meeting-transcribe")
  enter({isComposing: true})
  enter({keyCode: 229})
  assert.equal(f.calls.length, 0); assert.equal(f.intents.length, 0)
  item.props.onClick()
  assert.deepEqual(f.intents, ["model-meeting-transcribe"])
  fill("任意复杂输入")
  enter()
  assert.equal(f.calls.length, 0)
  fill("打开专家")
  enter({isComposing: true})
  assert.equal(f.intents.length, 1)
  enter()
  assert.equal(f.intents[1]?.type, "open_packs")
  assert.equal(f.intents[1]?.packSegment, "expert")
  assert.equal(f.calls.length, 0)
})
test("#1092 local matches are inert after leaving settings", () => {
  const f = harness()
  f.find(f.render(), n => n.type === "input" && n.props.type === "text").props.onChange({ target: { value: "截图翻译超" } })
  const item = f.find(f.render(), n => n.props?.["data-settings-match"] === "model-translation")
  f.render(false)
  item.props.onClick()
  f.render(true)
  item.props.onClick()
  assert.equal(f.intents.length, 0); assert.equal(f.calls.length, 0)
})
test("actual voice result/end only fill draft, never generate/apply/invoke mutating intent", () => {
  const f = harness()
  f.find(f.render(), n => n.type === "button" && n.props["aria-label"] === "语音输入").props.onClick()
  assert.equal(f.find(f.render(), n => n.type === "button" && n.props["aria-label"] === "停止语音输入").props.children.type, icons.IconStop)
  assert.equal(f.recognizers.length, 1)
  f.recognizers[0].onresult({ results: [[{ transcript: "开启连续听写" }]] }); f.recognizers[0].onend()
  assert.equal(f.find(f.render(), n => n.type === "input" && n.props.type === "text").props.value, "开启连续听写")
  assert.equal(f.calls.length, 0); assert.equal(f.intents.length, 0)
})
test("actual candidate and item selection have no effects; explicit confirm only submits selected ids", async () => {
  const f = harness()
  f.find(f.render(), n => n.type === "input" && n.props.type === "text").props.onChange({ target: { value: "少打扰我" } })
  await f.find(f.render(), n => n.type === "button" && n.props.children === "生成候选").props.onClick()
  await new Promise<void>(resolve => setTimeout(resolve, 0))
  assert.equal(f.calls.length, 1); assert.equal(f.calls[0].type, "settings.assistant.propose")
  const radios = f.rows(f.render()).filter(n => n.type === "input" && n.props.type === "radio")
  assert.equal(radios.length, 2); radios[1].props.onChange()
  const boxes = f.rows(f.render()).filter(n => n.type === "input" && n.props.type === "checkbox")
  boxes[1].props.onChange({ target: { checked: false } }); assert.equal(f.calls.length, 1)
  await f.find(f.render(), n => n.type === "button" && String(n.props.children).startsWith("确认提交")).props.onClick()
  await new Promise<void>(resolve => setTimeout(resolve, 0))
  assert.equal(f.calls.length, 2); assert.equal(f.calls[1].type, "settings.assistant.apply")
  assert.equal(f.calls[1].fields.userConfirmed, true); assert.equal(f.calls[1].fields.candidateId, "second")
  assert.equal(JSON.stringify(f.calls[1].fields.changeIds), '["one"]'); assert.equal(f.intents.length, 0)
})
test("actual recognizer late callbacks after inactive are ignored", () => {
  const f = harness()
  f.find(f.render(), n => n.type === "button" && n.props["aria-label"] === "语音输入").props.onClick()
  f.render(false); f.recognizers[0].onresult({ results: [[{ transcript: "late" }]] }); f.recognizers[0].onend()
  assert.equal(f.find(f.render(false), n => n.type === "input" && n.props.type === "text").props.value, "")
  assert.equal(f.calls.length, 0)
})
test("transport ACK and wrong correlation never resolve save; matching backend receipt does", async () => {
  const previous = (globalThis as any).chrome, listeners = new Set<(message: any) => void>()
  let sent: any
  ;(globalThis as any).chrome = { runtime: { onMessage: { addListener(fn: any) { listeners.add(fn) }, removeListener(fn: any) { listeners.delete(fn) } }, sendMessage: async (m: any) => { sent = m; return { ok: true } } } }
  try {
    let resolved = false
    const pending = requestSemanticSettings("settings.assistant.apply", { proposalId: "owned", candidateId: "first", changeIds: ["one"], userConfirmed: true }, new AbortController().signal).then(result => { resolved = true; return result })
    await Promise.resolve(); assert.equal(resolved, false)
    for (const fn of listeners) fn({ id: "foreign", type: "settings.assistant.receipt", proposalId: "owned", items: [] })
    for (const fn of listeners) fn({ id: sent.id, type: "settings.assistant.receipt", proposalId: "foreign", items: [] })
    await Promise.resolve(); assert.equal(resolved, false)
    for (const fn of listeners) fn({ id: sent.id, type: "settings.assistant.receipt", proposalId: "owned", items: [] })
    assert.equal((await pending).type, "settings.assistant.receipt"); assert.equal(listeners.size, 0)
  } finally { (globalThis as any).chrome = previous }
})

// Cache compiled code only. A new harness still creates its own VM contexts,
// CommonJS exports, hooks and stores, including when a test mutates the source.
const navigationScripts = new Map<string, { source: string; code: string; imports: string[] }>()
function navigationScript(filename: string, source: string) {
  const prior = navigationScripts.get(filename)
  if (prior?.source === source) return prior
  const code = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX } }).outputText
  const imports = ts.preProcessFile(code, true, true).importedFiles.map(file => file.fileName)
  const compiled = { source, code, imports }
  navigationScripts.set(filename, compiled)
  return compiled
}

/**
 * Full production components run with deterministic React hooks and inert browser
 * ports. Only unrelated leaf UI bodies and activity transport are replaced. The
 * real store defaults/reducer, parser, component callbacks and host lifecycle run.
 */
function settingsNavigationHarness(full = true, sourceOverrides: Record<string, string> = {}, meetingWorkspace = false) {
  const root = path.resolve(process.cwd(), "src/sidepanel"), at = (relative: string) => path.resolve(root, relative)
  const modules = new Map<string, any>()
  const listeners = new Map<string, Set<(event: any) => void>>()
  const toasts: string[] = [], actions: any[] = [], messages: any[] = [], messageCallbacks: any[] = [], tabRequests: any[] = [], intentResults: Promise<string>[] = []
  const stateWrites = new Set<(owner: unknown, value: any) => void>()
  const deferred = () => { let resolve!: (value?: any) => void, reject!: (reason?: any) => void; const promise = new Promise<any>((yes, no) => { resolve = yes; reject = no }); return { promise, resolve, reject } }
  const slots = new Map<string, { cells: any[]; effects: any[] }>()
  let frame: { cells: any[]; effects: any[] } | undefined, cursor = 0, effectCursor = 0
  let store: any, state: any, host: any, hostAvailable = true
  const effectQueue: Array<() => void> = []
  let passiveEffectsDeferred = false
  const flushEffects = () => { while (effectQueue.length) effectQueue.shift()!() }
  const react: any = {
    createContext: (value: any) => { const context: any = { current: value }; context.Provider = { context }; return context },
    useContext: (context: any) => context.current,
    useState: (initial: any) => { const owned = frame!, at = cursor++; if (!(at in owned.cells)) owned.cells[at] = typeof initial === "function" ? initial() : initial; return [owned.cells[at], (value: any) => { owned.cells[at] = typeof value === "function" ? value(owned.cells[at]) : value; for (const wrote of stateWrites) wrote(owned, owned.cells[at]) }] },
    useRef: (initial: any) => { const owned = frame!, at = cursor++; if (!(at in owned.cells)) owned.cells[at] = { current: initial }; return owned.cells[at] },
    useCallback: (fn: any, deps: any[]) => react.useMemo(() => fn, deps),
    useMemo: (fn: any, deps: any[]) => {
      const owned = frame!, at = cursor++, old = owned.cells[at]
      if (!old || deps.length !== old.deps.length || deps.some((value, index) => value !== old.deps[index])) owned.cells[at] = { deps, value: fn() }
      return owned.cells[at].value
    },
    useId: () => { const owned = frame!, at = cursor++; if (!(at in owned.cells)) owned.cells[at] = `navigation-${at}`; return owned.cells[at] },
    useEffect: (effect: () => any, deps: any[]) => {
      const owned = frame!, at = effectCursor++, old = owned.effects[at]
      if (!old || deps.length !== old.deps.length || deps.some((value, index) => value !== old.deps[index])) {
        const next = { deps, cleanup: undefined as any }
        owned.effects[at] = next
        effectQueue.push(() => { old?.cleanup?.(); next.cleanup = effect() })
      }
    },
  }
  const runtime = { jsx: (type: any, props: any) => ({ type, props }), jsxs: (type: any, props: any) => ({ type, props }), Fragment: "fragment" }
  class CustomEventValue {
    defaultPrevented = false
    constructor(public type: string, private options?: any) {}
    get detail() { return this.options?.detail }
    preventDefault() { if (this.options?.cancelable) this.defaultPrevented = true }
  }
  const windowValue = {
    location: { pathname: full ? "/tabs/workspace.html" : "/sidepanel.html", search: "" },
    matchMedia: () => ({ matches: true, addEventListener() {}, removeEventListener() {} }),
    addEventListener: (name: string, fn: any) => { if (!listeners.has(name)) listeners.set(name, new Set()); listeners.get(name)!.add(fn) },
    removeEventListener: (name: string, fn: any) => { listeners.get(name)?.delete(fn) },
    dispatchEvent: (event: any) => { if (event.type === "cmspark:toast") toasts.push(event.detail); for (const fn of [...(listeners.get(event.type) || [])]) fn(event); return true },
    setTimeout: () => 1, clearTimeout() {}, confirm: () => false,
  }
  const chromeValue = { runtime: {
    getURL: (value: string) => "chrome-extension://owned/" + value,
    sendMessage: (...args: any[]) => { messages.push(args[0]); if (typeof args[1] === "function") messageCallbacks.push(args[1]); return Promise.resolve(undefined) },
    onMessage: { addListener() {}, removeListener() {} },
  }, tabs: { create: (options: any) => { const pending = deferred(); tabRequests.push({ options, ...pending }); return pending.promise }, query() { assert.fail("unrelated tab query") } } }
  const leafExports: Record<string, string[]> = {
    "ui/Modal": ["Modal"], UserEnvSection: ["UserEnvSection"], SiteCounterSettingsSection: ["SiteCounterSettingsSection"],
    NetSecSettingsSection: ["NetSecSettingsSection"], CapabilityProfileSection: ["CapabilityProfileSection"], OutboundMcpSettingsSection: ["OutboundMcpSettingsSection"],
    CodingHandoffSettingsSection: ["CodingHandoffSettingsSection"], HotkeyCaptureField: ["HotkeyCaptureField"], AutopilotConsequenceMatrix: ["AutopilotConsequenceMatrix"],
    KnowledgeSubPanel: ["KnowledgeSubPanel"], McpPanel: ["McpPanel"], AppsPanel: ["AppsPanel"], PacksPanel: ["PacksPanel"], BoardPanel: ["BoardPanel"], MeetingPanel: ["MeetingPanel"],
    ProjectPanel: ["ProjectPanel"], "personal-workspace/RecentActivitySources": ["RecentActivitySources"],
  }
  const dispatch = (action: any) => { actions.push(action); state = store.agentReducer(state, action) }
  // Resolve the emitted graph before running any component. Otherwise every
  // nested TypeScript compilation consumes its parent's 1000 ms VM budget.
  const prepared = new Map<string, { code: string; dependencies: Map<string, string> }>()
  const leaves = new Map(Object.entries(leafExports).map(([name, exports]) => [at("components/" + name), exports]))
  function prepare(filename: string) {
    if (prepared.has(filename)) return
    const { code, imports } = navigationScript(filename, sourceOverrides[filename] ?? fs.readFileSync(filename, "utf8"))
    const dependencies = new Map<string, string>()
    prepared.set(filename, { code, dependencies })
    for (const id of imports) {
      if (!id.startsWith(".")) continue
      const target = path.resolve(path.dirname(filename), id)
      if (leaves.has(target) || target === at("components/personal-workspace/useActivity") || target === at("components/ThreadList")) continue
      const actual = [target + ".ts", target + ".tsx", target + "/index.ts", target + "/index.tsx"].find(file => fs.existsSync(file))
      if (!actual) throw new Error(`missing actual component dependency ${id}`)
      dependencies.set(id, actual)
      prepare(actual)
    }
  }
  for (const entry of ["store/agentStore.tsx", "components/ContextPanelHost.tsx", "components/SettingsSlideout.tsx",
    "components/SettingsIntentBar.tsx", "components/WorkspaceFrame.tsx", ...(meetingWorkspace ? ["navigation/open-workbench.ts"] : [])]) {
    prepare(at(entry))
  }
  function load(filename: string): any {
    filename = path.resolve(filename)
    if (modules.has(filename)) return modules.get(filename)
    const compiled = prepared.get(filename)
    if (!compiled) throw new Error(`unprepared settings module ${filename}`)
    const output: any = {}
    modules.set(filename, output)
    const loadDependency = (id: string) => {
      if (id === "react") return react
      if (id === "react/jsx-runtime") return runtime
      if (id === "react-dom") return { createPortal: () => assert.fail("unrelated floating window opened") }
      if (filename === at("ui/Mascot.tsx") && id === "data-base64:../../../../desktop/assets/mini.svg") {
        // Match Plasmo's data-base64 transform for the bundled desktop asset.
        const svg = fs.readFileSync(path.resolve(path.dirname(filename), id.slice("data-base64:".length)), "utf8")
        return { __esModule: true, default: "data:image/svg+xml;base64," + btoa(svg) }
      }
      assert.ok(id.startsWith("."), `unexpected nonlocal component dependency ${id}`)
      const target = path.resolve(path.dirname(filename), id)
      if (target === at("store/agentStore") && store) return { ...store, useAgentStore: () => ({ state, dispatch }) }
      if (target === at("components/ContextPanelHost") && path.basename(filename) === "SettingsSlideout.tsx" && !hostAvailable) return { ...load(target + ".tsx"), useContextPanelHostOptional: () => null }
      if (target === at("components/personal-workspace/useActivity")) return { useActivity: () => ({ snapshot: null }) }
      if (target === at("components/ThreadList")) return { createBlankThread: () => assert.fail("unrelated thread creation") }
      const leaf = leaves.get(target)
      if (leaf) return Object.fromEntries(leaf.map(name => [name, function InertUnrelatedLeaf() { assert.fail("unrelated leaf was mounted") }]))
      const actual = compiled.dependencies.get(id)
      if (!actual) throw new Error(`unprepared component dependency ${id}`)
      return load(actual)
    }
    vm.runInNewContext(compiled.code, { exports: output, require: loadDependency, window: windowValue, chrome: chromeValue,
      document: { querySelector: () => null }, localStorage: { getItem: () => null, setItem() {} },
      CustomEvent: CustomEventValue, URL, URLSearchParams, AbortController, TextEncoder, TextDecoder, crypto: { randomUUID: () => "owned-uuid" },
      requestAnimationFrame: () => 1, cancelAnimationFrame() {}, setTimeout: () => 1, clearTimeout() {}, console,
    }, { timeout: 1000, filename })
    return output
  }
  store = load(at("store/agentStore.tsx"))
  state = { ...store.initialState, settingsOpen: true }
  const hostModule = load(at("components/ContextPanelHost.tsx"))
  const slideout = load(at("components/SettingsSlideout.tsx"))
  const intentBar = load(at("components/SettingsIntentBar.tsx"))
  const workspace = load(at("components/WorkspaceFrame.tsx"))
  const rows = (node: any): any[] => !node || typeof node !== "object" ? [] : Array.isArray(node) ? node.flatMap(rows) : [node, ...rows(node.props?.children)]
  function render(key: string, fn: any, props: any = {}) {
    if (!slots.has(key)) slots.set(key, { cells: [], effects: [] })
    frame = slots.get(key); cursor = 0; effectCursor = 0
    const ui = fn(props)
    if (ui?.type?.context) { ui.type.context.current = ui.props.value; host = ui.props.value }
    frame = undefined
    if (!passiveEffectsDeferred) flushEffects()
    return ui
  }
  const renderHost = () => render("host", hostModule.ContextPanelHostProvider, { capabilityLevel: "computer", children: null,
    openMeetingWorkspace: meetingWorkspace ? load(at("navigation/open-workbench.ts")).openWorkbench : undefined })
  const renderWorkspace = () => render("workspace", workspace.WorkspaceFrame, { children: null })
  const renderSlideout = () => render("slideout", slideout.SettingsSlideout)
  const find = (ui: any, predicate: (node: any) => boolean) => { const found = rows(ui).filter(predicate); assert.equal(found.length, 1); return found[0] }
  function assistant() {
    const ui = renderSlideout()
    return find(ui, n => n.type === intentBar.SettingsIntentBar).props
  }
  renderHost(); renderWorkspace()
  return {
    actions, messages, messageCallbacks, dispatch, toasts, tabRequests, intentResults, deferred, rows, find, renderHost, renderWorkspace, renderSlideout, assistant,
    host: () => host, state: () => state,
    setState(patch: any) { state = { ...state, ...patch }; renderHost(); renderWorkspace() },
    setSettingsOpen(open: boolean) { dispatch({ type: "SET_SETTINGS_OPEN", open }); renderHost(); renderWorkspace() },
    deferEffects() { passiveEffectsDeferred = true },
    flushEffects() { passiveEffectsDeferred = false; flushEffects() },
    pendingEffects: () => effectQueue.length,
    selectThread(threadId: string) { dispatch({ type: "SET_ACTIVE_THREAD", threadId }); renderHost(); renderWorkspace() },
    batchedThreadABA() {
      const threadId = state.activeThreadId, revision = state.activeThreadSelectionRevision
      assert.equal(typeof threadId, "string")
      dispatch({ type: "SET_ACTIVE_THREAD", threadId: threadId === "owner-a" ? "owner-b" : "owner-a" })
      dispatch({ type: "SET_ACTIVE_THREAD", threadId })
      assert.equal(state.activeThreadId, threadId); assert.equal(state.activeThreadSelectionRevision, revision + 2)
      // One render after both real reducer selections, as in React's batched ABA.
      renderHost(); renderWorkspace()
    },
    noHost() { hostAvailable = false; modules.delete(at("components/SettingsSlideout.tsx")); Object.assign(slideout, load(at("components/SettingsSlideout.tsx"))) },
    renderBar: (props = assistant()) => render("intent", intentBar.SettingsIntentBar, { ...props, onIntent: (...args: any[]) => {
      const result = props.onIntent(...args); intentResults.push(Promise.resolve(result)); return result
    } }),
    destination(destination: "activity" | "todos") { assistant().onOpenDestination(destination) },
    nextBarMessage() {
      const owner = slots.get("intent"); assert.ok(owner)
      return new Promise<void>(resolve => {
        const wrote = (changed: unknown, value: any) => {
          if (changed === owner && typeof value === "string" && value.length > 0) { stateWrites.delete(wrote); resolve() }
        }
        stateWrites.add(wrote)
      })
    },
    close() { flushEffects(); for (const entry of slots.values()) for (const effect of entry.effects) effect?.cleanup?.(); listeners.clear(); stateWrites.clear() },
  }
}
test("the settings compilation cache tracks source changes and never reuses evaluated state", () => {
  const file = path.resolve("src/sidepanel/components/SettingsSlideout.tsx")
  const first = settingsNavigationHarness()
  try {
    first.setSettingsOpen(false)
    assert.equal(first.state().settingsOpen, false)
    let observed = ""
    try { settingsNavigationHarness(true, { [file]: 'throw new Error("edited component")' }).close() }
    catch (error) { observed = String(error) }
    assert.match(observed, /edited component/)
    const fresh = settingsNavigationHarness()
    try {
      assert.equal(fresh.state().settingsOpen, true)
      assert.ok(fresh.state() !== first.state())
      assert.ok(fresh.renderSlideout())
    } finally { fresh.close() }
  } finally { first.close() }
})

test("#789 actual settings select resolves the legacy default and saves the chosen effort", () => {
  const f = settingsNavigationHarness()
  try {
    f.setState({ configHydratedFromCompanion: true, configRevision: "epoch:1", connectionState: "connected" })
    let ui = f.renderSlideout()
    const select = f.find(ui, n => n.type === "select" && n.props.id === "reasoning-effort")
    assert.equal(select.props.value, "high")
    assert.match(navigationText(ui), /实际发送 high/)
    assert.match(navigationText(ui), /393,216 Token/)
    assert.equal(f.rows(select).filter((n: any) => n.type === "option").map((n: any) => n.props.value).join(","), "none,low,high,max")
    select.props.onChange({ target: { value: "max" } })
    assert.equal(f.state().settingsDraft.value.reasoning_effort, "max")
    assert.equal(f.state().config.reasoning_effort, "medium")
    ui = f.renderSlideout()
    f.find(ui, n => n.type === "button" && n.props.children === "保存").props.onClick()
    const sent = f.messages.filter((m: any) => m.type === "config.set")
    assert.equal(sent.length, 1)
    assert.equal(sent[0].config.reasoning_effort, "max")
    f.setState({ config: { ...f.state().config, base_url: "https://relay.example/v1" } })
    assert.match(navigationText(f.renderSlideout()), /暂未确认支持/)
    assert.match(navigationText(f.renderSlideout()), /尚未收录/)
  } finally { f.close() }
})

const navigationTurn = async () => { for (let index = 0; index < 12; index++) await Promise.resolve() }
const navigationText = (node: any): string => Array.isArray(node) ? node.map(navigationText).join("") : node && typeof node === "object" ? navigationText(node.props?.children) : String(node ?? "")

test("#756 actual settings destination callback retains settings on security task and tab failure and closes only accepted current navigation", async () => {
  for (const blocker of [{ pendingSecurityConfirmations: [{ id: "owned-confirmation" }] }, { computerTask: { status: "running" } }, { computerTask: { status: "paused" } }]) {
    const f = settingsNavigationHarness(true)
    try { f.setState(blocker); f.destination("activity"); assert.equal(f.state().settingsOpen, true); assert.equal(f.tabRequests.length, 0); assert.match(f.toasts.at(-1)!, /先处理待确认/); assert.equal(f.actions.some(a => a.type === "SET_SETTINGS_OPEN" && !a.open), false) } finally { f.close() }
  }
  for (const fullPage of [true, false]) for (const change of ["task", "security", "settingsABA"] as const) {
    const f = settingsNavigationHarness(fullPage)
    try {
      f.deferEffects()
      if (change === "task") f.setState({ computerTask: { status: "running" } })
      if (change === "security") f.setState({ pendingSecurityConfirmations: [{ id: "owned-rendered-confirmation" }] })
      if (change === "settingsABA") { f.setSettingsOpen(false); f.setSettingsOpen(true) }
      assert.ok(f.pendingEffects() > 0, "production render completed before the prior event listener's passive cleanup")
      const actions = f.actions.length
      // Actual Slideout callback emits the real CustomEvent to the still-installed old listener.
      f.destination("activity")
      assert.equal(f.state().settingsOpen, true); assert.equal(f.tabRequests.length, 0)
      assert.equal(f.actions.slice(actions).some(a => a.type === "SET_SETTINGS_OPEN" && !a.open), false)
      assert.match(f.toasts.at(-1)!, change === "settingsABA" ? /页面已变化/ : /先处理待确认/)
      assert.ok(f.pendingEffects() > 0, "the old listener was rejected before passive cleanup ran")
      f.flushEffects()
      f.setState({ pendingSecurityConfirmations: [], computerTask: null })
      f.destination("todos")
      if (fullPage) assert.equal(f.state().settingsOpen, false)
      else {
        assert.equal(f.state().settingsOpen, true); assert.equal(f.tabRequests.length, 1)
        f.tabRequests[0].resolve({ id: 1 }); await navigationTurn(); assert.equal(f.state().settingsOpen, false)
      }
    } finally { f.close() }
  }
  const full = settingsNavigationHarness(true)
  try { full.destination("todos"); assert.equal(full.state().settingsOpen, false); const ui = full.renderWorkspace(); assert.equal(full.find(ui, n => n.props?.className === "cm-personal-mount" && n.props.hidden === false).props.children.props.destination, "todos") } finally { full.close() }
  for (const outcome of ["success", "failure", "left", "blocked", "thread", "threadABA", "beforePassiveTask", "beforePassiveSecurity", "beforePassiveSettingsABA", "ordinaryRender"] as const) {
    const f = settingsNavigationHarness(false)
    try {
      if (outcome === "threadABA") f.selectThread("owner-a")
      f.destination("activity"); assert.equal(f.state().settingsOpen, true); assert.equal(f.tabRequests.length, 1)
      assert.equal(f.tabRequests[0].options.url, "chrome-extension://owned/tabs/workspace.html?view=activity")
      f.destination("todos"); assert.equal(f.tabRequests.length, 1, "busy must not create a second tab")
      if (outcome === "left") { f.setState({ settingsOpen: false }); f.setState({ settingsOpen: true }) }
      if (outcome === "blocked") f.setState({ computerTask: { status: "running" } })
      if (outcome === "thread") f.selectThread("changed-owner")
      if (outcome === "threadABA") f.batchedThreadABA()
      if (outcome === "beforePassiveTask" || outcome === "beforePassiveSecurity" || outcome === "beforePassiveSettingsABA") {
        f.deferEffects()
        if (outcome === "beforePassiveTask") f.setState({ computerTask: { status: "running" } })
        if (outcome === "beforePassiveSecurity") f.setState({ pendingSecurityConfirmations: [{ id: "owned-new-confirmation" }] })
        if (outcome === "beforePassiveSettingsABA") { f.setSettingsOpen(false); f.setSettingsOpen(true) }
        assert.ok(f.pendingEffects() > 0, "the changed production component rendered but passive cleanup has not run")
      }
      if (outcome === "ordinaryRender") f.setState({ processingStatus: "unrelated render" })
      if (outcome === "failure") f.tabRequests[0].reject(new Error("owned tab refusal")); else f.tabRequests[0].resolve({ id: 1 })
      await navigationTurn()
      assert.equal(f.state().settingsOpen, outcome !== "success" && outcome !== "ordinaryRender")
      if (outcome === "beforePassiveTask" || outcome === "beforePassiveSecurity" || outcome === "beforePassiveSettingsABA") {
        assert.ok(f.pendingEffects() > 0, "late tab settled before any deferred passive effects")
        f.flushEffects()
      }
      if (outcome === "failure") assert.match(f.toasts.at(-1)!, /无法打开工作中心/)
    } finally { f.close() }
  }
})

test("the full workbench opens the meeting from settings and keeps pending security confirmations visible", async () => {
  const f = settingsNavigationHarness(true, {}, true)
  try {
    f.setState({ pendingSecurityConfirmations: [{ id: "pending" }] })
    assert.equal(await f.host().openPanelForce("meeting"), false)
    assert.equal(f.state().settingsOpen, true)
    f.setState({ pendingSecurityConfirmations: [] })
    assert.equal(await f.assistant().onIntent({ type: "open_meeting" }, () => true), "已打开会议工作台")
    assert.equal(f.state().settingsOpen, false)
    f.renderWorkspace()
    const tools = f.rows(f.renderWorkspace()).filter(n => n.props?.className === "cm-workbench-tool" && !n.props.hidden)
    assert.equal(tools.length, 1)
    assert.equal(tools[0].props.children.props.purpose, "meeting")
    f.setSettingsOpen(true)
    f.setSettingsOpen(false)
    assert.ok(f.rows(f.renderWorkspace()).some(n => n.props?.className === "cm-workbench-tool" && !n.props.hidden && n.props.children.props.purpose === "meeting"))
  } finally { f.close() }
})

test("#1092 opening experts from settings reveals the existing conversation and respects workspace blockers", async () => {
  for (const full of [true, false]) for (const command of ["打开专家", "打开场景与专家"]) {
    const f = settingsNavigationHarness(full)
    try {
      if (!full) f.setState({ navigationLayer: "project", navigationProjectId: "demo" })
      const props = f.assistant()
      f.find(f.renderBar(props), n => n.type === "input" && n.props.type === "text").props.onChange({ target: { value: command } })
      f.find(f.renderBar(props), n => n.type === "button" && navigationText(n) === command).props.onClick()
      await f.intentResults.at(-1)
      f.renderHost()
      assert.equal(f.state().settingsOpen, false)
      assert.equal(f.host().activePanel, "packs")
      assert.equal(f.host().packSegment, command === "打开专家" ? "expert" : undefined)
      if (full) assert.equal(f.find(f.renderWorkspace(), n => n.props?.className === "cm-chat-mount").props.hidden, false)
      else assert.equal(f.state().navigationLayer, "session")
      assert.equal(f.tabRequests.length, 0)
      assert.equal(f.messages.some(m => /^(settings\.assistant\.|config\.set|pack\.apply)/.test(m.type)), false)
    } finally { f.close() }
  }
})

test("#1092 blocked settings commands never mount a hidden panel or fetch its data", async () => {
  for (const blocker of [{ pendingSecurityConfirmations: [{ id: "new-confirmation" }] }, { computerTask: { status: "running" } }, { computerTask: { status: "paused" } }]) {
    const f = settingsNavigationHarness()
    try {
      const initial = f.assistant()
      f.setState(blocker)
      f.renderSlideout()
      for (const type of ["open_packs", "open_meeting"]) {
        // A click captured before a new blocker must also see the current guard.
        assert.match(await initial.onIntent({ type }, () => true), /暂时无法切换/)
        assert.match(f.toasts.at(-1)!, /先处理待确认/)
      }
      for (const [page, label] of [["tools-desktop", "打开应用面板"], ["data-knowledge", "打开知识面板"]]) {
        initial.onOpenSection(page)
        f.find(f.renderSlideout(), n => n.type === "button" && n.props.children === label).props.onClick()
        await navigationTurn()
      }
      f.renderHost()
      assert.equal(f.state().settingsOpen, true)
      assert.equal(f.host().activePanel, null)
      assert.equal(f.messages.some(m => ["apps.list", "knowledge.list", "pack.list"].includes(m.type)), false)
    } finally { f.close() }
  }
})

test("#756 actual settings rule navigation awaits guarded host and refuses superseded or unavailable destinations", async () => {
  for (const target of ["meeting", "packs"] as const) for (const allowed of [false, true]) {
    const f = settingsNavigationHarness()
    try {
      const pending = f.deferred(); f.host().registerBeforeClose(() => pending.promise)
      const props = f.assistant(); let ui = f.renderBar(props)
      f.find(ui, n => n.type === "input" && n.props.type === "text").props.onChange({ target: { value: target === "meeting" ? "打开会议" : "打开场景" } })
      ui = f.renderBar(props); f.find(ui, n => n.type === "button" && navigationText(n) === (target === "meeting" ? "打开会议" : "打开场景")).props.onClick()
      assert.equal(f.state().settingsOpen, true); assert.equal(f.host().activePanel, null)
      // Await the real component state receipt, not only its nested host promise.
      const messageUpdated = f.nextBarMessage()
      pending.resolve(allowed); await f.intentResults.at(-1); await messageUpdated; f.renderHost(); ui = f.renderBar(props)
      assert.equal(f.host().activePanel, allowed ? target : null); assert.equal(f.state().settingsOpen, !allowed)
      assert.equal(f.host().packSegment, allowed && target === "packs" ? "scene" : undefined)
      if (!allowed) assert.match(navigationText(ui), /面板尚未打开/)
    } finally { f.close() }
  }
  const immediate = settingsNavigationHarness()
  try {
    assert.equal(await immediate.assistant().onIntent({ type: "open_meeting" }, () => true), "已打开会议工作台")
    immediate.renderHost(); assert.equal(immediate.host().activePanel, "meeting"); assert.equal(immediate.state().settingsOpen, false)
  } finally { immediate.close() }
  const refused = settingsNavigationHarness()
  try {
    refused.host().registerBeforeClose(() => Promise.reject(new Error("owned finish failure")))
    assert.match(await refused.assistant().onIntent({ type: "open_packs" }, () => true), /尚未打开/)
    assert.equal(refused.state().settingsOpen, true)
  } finally { refused.close() }
  const f = settingsNavigationHarness()
  try {
    const pending = f.deferred(); f.host().registerBeforeClose(() => pending.promise)
    const props = f.assistant(), original = props.onIntent({ type: "open_meeting" }, () => true)
    const newer = f.host().openPanelForce("packs"); pending.resolve(true)
    assert.match(await original, /尚未打开/); assert.equal(await newer, true); f.renderHost()
    assert.equal(f.host().activePanel, "packs"); assert.equal(f.state().settingsOpen, true)
  } finally { f.close() }
  for (const change of ["thread", "batchedABA"] as const) {
    const changed = settingsNavigationHarness()
    try {
      changed.selectThread("owner-a")
      const pending = changed.deferred(); changed.host().registerBeforeClose(() => pending.promise)
      const result = changed.assistant().onIntent({ type: "open_meeting" }, () => true)
      if (change === "batchedABA") changed.batchedThreadABA(); else changed.selectThread("changed-owner")
      pending.resolve(true)
      assert.match(await result, /尚未打开/); assert.equal(changed.state().settingsOpen, true)
    } finally { changed.close() }
  }
  const missing = settingsNavigationHarness()
  try { missing.noHost(); assert.match(await missing.assistant().onIntent({ type: "open_meeting" }, () => true), /此处无法打开/); assert.equal(missing.state().settingsOpen, true) } finally { missing.close() }
})

test("#756 actual settings navigation generation cancels late host result before it can close reopened settings", async () => {
  const f = settingsNavigationHarness()
  try {
    const pending = f.deferred(); f.host().registerBeforeClose(() => pending.promise)
    const props = f.assistant(); let ui = f.renderBar(props)
    f.find(ui, n => n.type === "input" && n.props.type === "text").props.onChange({ target: { value: "打开会议" } })
    ui = f.renderBar(props); f.find(ui, n => n.type === "button" && navigationText(n) === "打开会议").props.onClick()
    f.renderBar({ ...props, active: false }); f.renderBar({ ...props, active: true })
    const actions = f.actions.length; pending.resolve(true); await f.intentResults.at(-1); ui = f.renderBar({ ...props, active: true })
    assert.equal(f.state().settingsOpen, true); assert.equal(f.actions.slice(actions).some(a => a.type === "SET_SETTINGS_OPEN" && !a.open), false)
    assert.doesNotMatch(navigationText(ui), /已打开会议工作台/)
  } finally { f.close() }
})


test("#754 actual offline voice rules navigate to voice settings without model requests or config writes", async () => {
  const phrases = ["开启连续听写", "经典短听", "开启热键", "关闭热键", "默认热键", "开启纠错", "关闭纠错", "浏览器听写", "本机识别", "开启实时出字", "关闭实时"]
  for (const phrase of phrases) {
    const f = settingsNavigationHarness()
    try {
      const props = f.assistant(); let ui = f.renderBar(props)
      f.find(ui, n => n.type === "input" && n.props.type === "text").props.onChange({ target: { value: phrase } })
      ui = f.renderBar(props)
      const beforeConfig = JSON.stringify(f.state().config), beforeActions = f.actions.length, beforeMessages = f.messages.length
      await f.find(ui, n => n.type === "button" && navigationText(n) === "打开语音设置").props.onClick()
      const settings = f.renderSlideout()
      assert.equal(f.find(settings, n => n.type?.name === "SettingsPage" && n.props?.id === "input-dictation").props.active, true, phrase)
      assert.equal(f.state().settingsOpen, true)
      assert.equal(JSON.stringify(f.state().config), beforeConfig)
      assert.equal(f.actions.length, beforeActions); assert.equal(f.messages.length, beforeMessages)
      assert.equal(f.intentResults.length, 0); assert.equal(f.tabRequests.length, 0)
      assert.match(navigationText(f.renderBar(props)), /已打开语音设置，请核对后手动更改/)
    } finally { f.close() }
  }
})

test("#754 offline rule navigation refuses missing destinations and stale inactive or disabled clicks", async () => {
  for (const mode of ["missing", "inactive", "disabled", "unknown"] as const) {
    const f = settingsNavigationHarness()
    try {
      const props = f.assistant(); let ui = f.renderBar(props)
      f.find(ui, n => n.type === "input" && n.props.type === "text").props.onChange({ target: { value: mode === "unknown" ? "随便说说" : "开启连续听写" } })
      ui = f.renderBar(mode === "missing" ? { ...props, onOpenSection: undefined } : props)
      const buttons = f.rows(ui).filter(n => n.type === "button" && n.props["data-settings-rule"])
      if (mode === "missing" || mode === "unknown") assert.equal(buttons.length, 0)
      else {
        assert.equal(buttons.length, 1)
        f.deferEffects()
        f.renderBar(mode === "inactive" ? { ...props, active: false } : { ...props, disabled: true })
        assert.ok(f.pendingEffects() > 0, "changed render has not run passive cleanup")
        // Invoke the prior render's real callback before passive cleanup can help it.
        await buttons[0].props.onClick()
        assert.ok(f.pendingEffects() > 0, "stale callback refused before passive cleanup")
      }
      assert.equal(f.find(f.renderSlideout(), n => n.type?.name === "SettingsPage" && n.props?.id === "input-dictation").props.active, false)
      assert.equal(f.state().settingsOpen, true); assert.equal(f.intentResults.length, 0)
    } finally { f.close() }
  }
})


test("actual settings preserves edited field until correlated save receipt", () => {
  const h = settingsNavigationHarness()
  h.dispatch({ type: "SET_CONNECTION", state: "connected" })
  h.dispatch({ type: "SET_CONFIG_SNAPSHOT", config: { base_url: "https://old.test/v1", model_name: "old" }, revision: "epoch:1" })
  h.dispatch({ type: "SET_CONFIG_HYDRATED", hydrated: true })
  let ui = h.renderSlideout()
  ui = h.renderSlideout()
  h.find(ui, n => n.type === "input" && n.props.value === "https://old.test/v1").props.onChange({ target: { value: "https://new.test/v1" } })
  h.dispatch({ type: "SET_CONFIG_SNAPSHOT", config: { base_url: "https://old.test/v1", model_name: "remote" }, revision: "epoch:2" })
  ui = h.renderSlideout()
  assert.equal(h.find(ui, n => n.type === "input" && n.props.value === "https://new.test/v1").props.value, "https://new.test/v1")
  h.find(ui, n => n.type === "button" && n.props.className === "cm-settings-save").props.onClick()
  const sent = h.messages.filter(m => m.type === "config.set").at(-1)
  assert.equal(sent.id, "settings-save:owned-uuid")
  assert.equal(sent.config_revision, "epoch:2")
  assert.deepEqual(Object.keys(sent.config), ["base_url"])
  assert.equal(h.state().settingsOpen, true)
  h.dispatch({ type: "SET_CONFIG_SNAPSHOT", config: { base_url: "https://new.test/v1", model_name: "remote" }, revision: "epoch:3", id: sent.id, appliedRevision: "epoch:3" })
  ui = h.renderSlideout()
  assert.equal(h.state().settingsOpen, true)
  assert.equal(h.state().config.base_url, "https://new.test/v1")
  assert.match(navigationText(ui), /已保存/)
})

test("actual settings remains open when a conflicting receipt lacks write proof", () => {
  const h = settingsNavigationHarness()
  try {
    h.dispatch({ type: "SET_CONNECTION", state: "connected" })
    h.dispatch({ type: "SET_CONFIG_SNAPSHOT", config: { base_url: "https://old.test/v1" }, revision: "epoch:1" })
    h.dispatch({ type: "SET_CONFIG_HYDRATED", hydrated: true })
    h.renderSlideout()
    let ui = h.renderSlideout()
    h.find(ui, n => n.type === "input" && n.props.value === "https://old.test/v1").props.onChange({ target: { value: "https://new.test/v1" } })
    ui = h.renderSlideout()
    h.find(ui, n => n.type === "button" && n.props.className === "cm-settings-save").props.onClick()
    const sent = h.messages.filter(m => m.type === "config.set").at(-1)
    h.dispatch({ type: "SET_CONFIG_SNAPSHOT", config: { base_url: "https://new.test/v1" }, revision: "epoch:2", id: sent.id })
    h.renderSlideout()
    assert.equal(h.state().settingsOpen, true)
    assert.equal(h.state().settingsDraft?.conflicts.base_url, true)
  } finally { h.close() }
})

test("actual settings keeps draft visible when a save outcome is unknown", () => {
  const h = settingsNavigationHarness()
  try {
    h.dispatch({ type: "SET_CONNECTION", state: "connected" })
    h.dispatch({ type: "SET_CONFIG_SNAPSHOT", config: { base_url: "https://old.test/v1" }, revision: "epoch:1" })
    h.dispatch({ type: "SET_CONFIG_HYDRATED", hydrated: true })
    h.renderSlideout()
    let ui = h.renderSlideout()
    h.find(ui, n => n.type === "input" && n.props.value === "https://old.test/v1").props.onChange({ target: { value: "https://new.test/v1" } })
    ui = h.renderSlideout()
    h.find(ui, n => n.type === "button" && n.props.className === "cm-settings-save").props.onClick()
    h.dispatch({ type: "SETTINGS_SAVE_UNKNOWN", id: "settings-save:owned-uuid" })
    ui = h.renderSlideout()
    assert.equal(h.state().settingsOpen, true)
    assert.match(navigationText(ui), /保存结果未知/)
    assert.equal(h.find(ui, n => n.type === "input" && n.props.value === "https://new.test/v1").props.value, "https://new.test/v1")
    assert.equal(h.find(ui, n => n.type === "button" && n.props.className === "cm-settings-save").props.disabled, true)
  } finally { h.close() }
})

test("#865 the dictation engine page names a saved external service before its fields open", () => {
  const external = { style: "deepseek", baseUrl: "", normalizedUrl: "https://asr.example.test/v1/audio/transcriptions", model: "whisper-1", limitNote: "deepseek-docs" }
  const samples = [
    { name: "saved and not enabled", sttEngine: "browser", keyConfigured: true, named: true, fieldsOpen: false },
    { name: "enabled", sttEngine: "external", keyConfigured: true, named: true, fieldsOpen: true },
    { name: "never saved", sttEngine: "browser", keyConfigured: false, named: false, fieldsOpen: false },
  ]
  for (const sample of samples) {
    const h = settingsNavigationHarness()
    try {
      h.dispatch({ type: "SET_CONNECTION", state: "connected" })
      h.dispatch({ type: "SET_VOICE_MODEL_STATE", modelState: {
        sttEngine: sample.sttEngine, localModelId: "small", recommendedModelId: "small", models: {}, binary: { status: "not_found" },
        diskBudgetMB: 4096, diskUsedMB: 0, external: { ...external, keyConfigured: sample.keyConfigured },
      } })
      h.assistant().onOpenSection("input-dictation-engine")
      const ui = h.renderSlideout()
      const page = h.find(ui, n => n.type?.name === "SettingsPage" && n.props?.id === "input-dictation-engine")
      assert.equal(page.props.active, true, sample.name)
      assert.equal(navigationText(page).includes("外部转写已配置"), sample.named, sample.name)
      assert.equal(navigationText(page).includes("保存外部转写"), sample.fieldsOpen, sample.name)
      const radio = h.find(page, n => n.type === "label" && navigationText(n).startsWith("外部转写"))
      assert.equal(radio.props.children[0].props.type, "radio", "the radio stays the first child of its label")
      assert.equal(navigationText(radio).includes("外部转写已配置"), sample.named, `${sample.name}: the line is read with the external radio`)
      for (const id of ["model-chat", "input-dictation"]) {
        assert.equal(navigationText(h.find(ui, n => n.type?.name === "SettingsPage" && n.props?.id === id)).includes("外部转写已配置"), false, id)
      }
      assert.equal(h.messages.filter(message => message.type.startsWith("voice.model.set")).length, 0, sample.name)
    } finally { h.close() }
  }
})
