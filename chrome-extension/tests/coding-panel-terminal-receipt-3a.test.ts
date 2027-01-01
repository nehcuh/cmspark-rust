/**
 * Phase 3a product cases render CodingAgentPanel. They describe the receipt
 * sequence a later fix can pass. The closed-settings confirmation is a probe:
 * it does not click the panel. The ACP case locks the current list gate and
 * is not a request to add a settings id.
 */
import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs"
import path from "node:path"
import vm from "node:vm"
import ts from "typescript"
import { codingHandoffCopy } from "../src/sidepanel/coding-handoff/copy"

function textOf(node: any): string {
  if (node == null || typeof node === "boolean") return ""
  if (typeof node === "string" || typeof node === "number") return String(node)
  if (Array.isArray(node)) return node.map(textOf).join("")
  if (typeof node === "object") return textOf(node.props?.children)
  return ""
}

function harness() {
  const root = path.resolve(process.cwd(), "src/sidepanel")
  const at = (relative: string) => path.resolve(root, relative)
  const modules = new Map<string, any>()
  const messages: any[] = []
  const callbacks: Array<((response?: any) => void) | undefined> = []
  let lastError: { message: string } | undefined
  let uuid = 0
  const slots = new Map<string, { cells: any[]; effects: any[] }>()
  let frame: { cells: any[]; effects: any[] } | undefined
  let cursor = 0
  let effectCursor = 0
  const effectQueue: Array<() => void> = []
  const flush = () => { while (effectQueue.length) effectQueue.shift()!() }
  const react: any = {
    createContext: (value: any) => { const context: any = { current: value }; context.Provider = { context }; return context },
    useContext: (context: any) => context.current,
    useState: (initial: any) => {
      const owned = frame!, index = cursor++
      if (!(index in owned.cells)) owned.cells[index] = typeof initial === "function" ? initial() : initial
      return [owned.cells[index], (value: any) => { owned.cells[index] = typeof value === "function" ? value(owned.cells[index]) : value }]
    },
    useRef: (initial: any) => {
      const owned = frame!, index = cursor++
      if (!(index in owned.cells)) owned.cells[index] = { current: initial }
      return owned.cells[index]
    },
    useCallback: (fn: any, deps: any[]) => react.useMemo(() => fn, deps),
    useMemo: (fn: any, deps: any[]) => {
      const owned = frame!, index = cursor++, old = owned.cells[index]
      if (!old || deps.length !== old.deps.length || deps.some((value: any, i: number) => value !== old.deps[i])) owned.cells[index] = { deps, value: fn() }
      return owned.cells[index].value
    },
    useId: () => { const owned = frame!, index = cursor++; if (!(index in owned.cells)) owned.cells[index] = `panel-${index}`; return owned.cells[index] },
    useEffect: (effect: () => any, deps: any[]) => {
      const owned = frame!, index = effectCursor++, old = owned.effects[index]
      if (!old || !deps || deps.length !== old.deps.length || deps.some((value: any, i: number) => value !== old.deps[i])) {
        const next = { deps: deps || [], cleanup: undefined as any }
        owned.effects[index] = next
        effectQueue.push(() => { old?.cleanup?.(); next.cleanup = effect() })
      }
    },
    memo: (component: any) => component,
  }
  const runtime = { jsx: (type: any, props: any) => ({ type, props }), jsxs: (type: any, props: any) => ({ type, props }), Fragment: "fragment" }
  const leaves = new Set([
    "ui/Modal", "UserEnvSection", "SiteCounterSettingsSection", "NetSecSettingsSection",
    "CapabilityProfileSection", "OutboundMcpSettingsSection", "HotkeyCaptureField",
    "AutopilotConsequenceMatrix", "KnowledgeSubPanel", "McpPanel", "AppsPanel", "PacksPanel",
    "BoardPanel", "MeetingPanel", "ProjectPanel", "personal-workspace/RecentActivitySources",
  ])
  const extraListeners = new Set<(msg:any)=>void>()
  const chromeValue = { runtime: {
    get lastError() { return lastError },
    getURL: (value: string) => value,
    sendMessage: (message: any, callback?: (response?: any) => void) => {
      messages.push(message)
      callbacks.push(typeof callback === "function" ? callback : undefined)
      return Promise.resolve()
    },
    onMessage: { addListener(fn:(msg:any)=>void) { extraListeners.add(fn) }, removeListener(fn:(msg:any)=>void) { extraListeners.delete(fn) } },
  }, tabs: { query() {}, create: () => Promise.resolve({}) }, storage: { local: { get() {}, remove() {} } } }
  const store = load(at("store/agentStore.tsx"))
  let state = store.initialState
  const dispatch = (action: any) => { state = store.agentReducer(state, action) }

  function load(filename: string): any {
    filename = path.resolve(filename)
    if (modules.has(filename)) return modules.get(filename)
    const output: any = {}
    modules.set(filename, output)
    const code = ts.transpileModule(fs.readFileSync(filename, "utf8"), {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
    }).outputText
    vm.runInNewContext(code, {
      exports: output,
      require: (id: string) => {
        if (id === "react") return react
        if (id === "react/jsx-runtime") return runtime
        if (!id.startsWith(".")) throw new Error(`unexpected nonlocal dependency ${id} from ${path.basename(filename)}`)
        const target = path.resolve(path.dirname(filename), id)
        if (target === at("store/agentStore")) return { ...store, useAgentStore: () => ({ state, dispatch }) }
        if (target === at("components/ContextPanelHost")) return { useContextPanelHostOptional: () => null, useContextPanelHost() { throw new Error("host") } }
        const leaf = [...leaves].find(name => target === at("components/" + name))
        if (leaf) return new Proxy({}, { get: () => function UnmountedLeaf() { return null } })
        const actual = [target + ".ts", target + ".tsx", target + "/index.ts", target + "/index.tsx"].find(file => fs.existsSync(file))
        if (!actual) throw new Error(`missing dependency ${id} from ${path.basename(filename)}`)
        return load(actual)
      },
      chrome: chromeValue, TextEncoder, AbortController,
      window: { setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {}, requestAnimationFrame: () => 1, addEventListener() {}, removeEventListener() {}, dispatchEvent: () => true, matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }), location: { pathname: "/sidepanel.html", search: "" } },
      document: { addEventListener() {}, removeEventListener() {}, hidden: false },
      navigator: { userAgent: "node", clipboard: { writeText: async () => {} } },
      crypto: { randomUUID: () => `panel-${++uuid}` },
      setTimeout: () => 1, clearTimeout() {}, setInterval: () => 1, clearInterval() {},
      console,
    }, { timeout: 5000, filename: path.basename(filename) })
    return output
  }

  function render(name: string, component: any, props?: any) {
    if (!slots.has(name)) slots.set(name, { cells: [], effects: [] })
    frame = slots.get(name)
    cursor = 0
    effectCursor = 0
    const ui = component(props)
    frame = undefined
    flush()
    return ui
  }

  const panelModule = load(at("components/CodingAgentPanel.tsx"))
  const settingsModule = load(at("components/SettingsSlideout.tsx"))
  const props = {
    open: true,
    onClose() {},
    workspaceRoot: "/repo",
    messages: [] as Array<{role:string;content:string}>,
    seedGoal: "检查这个仓库",
    threadId: "thread-a",
    acpEnabled: false,
    acpAgents: [{ id: "agent-1", display_name: "Local", enabled: true, command: "agent", profile: "default" }],
  }
  return {
    messages, callbacks, dispatch, props,
    mockCurrentWindow(id:number) { Object.assign(chromeValue,{windows:{async getCurrent(){return {id}}}}) },
    state: () => state,
    setLastError(error?: { message: string }) { lastError = error },
    renderPanel() { return render("panel", panelModule.CodingAgentPanel, props) },
    renderClosedSettings() { return render("settings", settingsModule.SettingsSlideout) },
    rows(node: any): any[] { return !node || typeof node !== "object" ? [] : Array.isArray(node) ? node.flatMap(child => this.rows(child)) : [node, ...this.rows(node.props?.children)] },
    checkbox(view: any, label: string) {
      return this.rows(view).find((node: any) => node.type === "label" && textOf(node).includes(label))
    },
    terminalInput(view: any) {
      const label = this.checkbox(view, codingHandoffCopy.panelOpenLocalTerminal)
      return this.rows(label).find((node: any) => node.type === "input" && node.props?.type === "checkbox")
    },
    prepare() {
      dispatch({ type: "SET_CONNECTION", state: "connected" })
      dispatch({ type: "SET_THREADS", threads: [{ id: "thread-a", workspace_root: "/repo" }] })
      dispatch({ type: "SET_ACTIVE_THREAD", threadId: "thread-a" })
      dispatch({ type: "SET_CONFIG_SNAPSHOT", config: { ...state.config, coding_handoff: { open_local_terminal: false } }, revision: "epoch:1" })
      dispatch({ type: "SET_CONFIG_HYDRATED", hydrated: true })
      const view = this.renderPanel()
      return this.renderPanel() || view
    },
    configSets() { return messages.filter(message => message?.type === "config.set") },
    errorSocket() {
      const effects: Array<() => void> = []
      const refs: any[] = []
      let cursor = 0
      let listener: ((message: any) => void) | undefined
      const socketReact = {
        useRef(value: any) { const owned = refs[cursor] || { current: value }; refs[cursor] = owned; cursor += 1; return owned },
        useEffect(effect: () => void) { effects.push(effect) },
      }
      const output: any = {}
      const code = ts.transpileModule(fs.readFileSync(at("hooks/useWebSocket.ts"), "utf8"), {
        compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
      }).outputText
      vm.runInNewContext(code, {
        exports: output, console,
        require: (id: string) => {
          if (id === "react") return socketReact
          if (id === "../store/agentStore") return { useAgentStore: () => ({ state, dispatch }), overlayStandbyFromError: () => null }
          if (id === "../utils/settings-draft") return load(at("utils/settings-draft.ts"))
          if (id === "../utils/coding-operation-send") return load(at("utils/coding-operation-send.ts"))
          if (id === "../utils/coding-control-message") return load(at("utils/coding-control-message.ts"))
          if (id === "../utils/project-request") return load(at("utils/project-request.ts"))
          if (id === "../coding-handoff/workspace-hints") return load(at("coding-handoff/workspace-hints.ts"))
          const Stub = function Stub() {}
          const fn: any = new Proxy(Stub, { get: () => fn, apply: () => undefined })
          return new Proxy({}, { get: () => fn })
        },
        chrome: { runtime: { lastError: null, onMessage: { addListener(fn: any) { listener = fn }, removeListener() {} }, sendMessage() {}, connect: () => ({ disconnect() {} }) }, storage: { local: { get() {}, remove() {} } } },
        document: { addEventListener() {}, removeEventListener() {} },
        window: { dispatchEvent: () => true }, setInterval: () => 1, clearInterval() {},
      }, { timeout: 5000, filename: "useWebSocket.ts" })
      cursor = 0
      output.useWebSocket()
      for (const effect of effects) effect()
      assert.equal(typeof listener, "function")
      return { send: (message: any) => {listener!(message); for (const fn of extraListeners) fn(message)} }
    },
  }
}

function receiptGaps(ui: ReturnType<typeof harness>, index: number) {
  const gaps: string[] = []
  const sent = ui.messages[index]
  if (!sent || sent.type !== "config.set") gaps.push("config.set missing")
  else {
    if (typeof sent.id !== "string" || !/^settings-save:[A-Za-z0-9_-]+$/.test(sent.id)) gaps.push(`id=${String(sent.id)}`)
    if (sent.config_revision !== "epoch:1") gaps.push(`config_revision=${String(sent.config_revision)}`)
    if (typeof ui.callbacks[index] !== "function") gaps.push("config.set has no receipt callback")
  }
  return gaps
}

function workspaceReply(ui:ReturnType<typeof harness>,path:string|null,request?:any) {
  if (!request) {
    ui.renderPanel()
    request = ui.messages.filter(m=>m.type==="acp.sessions.list").at(-1)
  }
  assert.equal(request.include_current_workspace,true)
  const callback = ui.callbacks[ui.messages.indexOf(request)]
  assert.ok(callback)
  callback!({type:"acp.sessions.list_result",thread_id:request.thread_id,request_id:request.request_id,
    status:"ok",rows:[],current_workspace:path})
}

test("probe: a closed settings page still confirms an accepted immediate save", () => {
  const ui = harness()
  ui.prepare()
  assert.equal(ui.state().settingsOpen, false)
  ui.dispatch({
    type: "BEGIN_IMMEDIATE_SAVE", id: "settings-save:probe", revision: "epoch:1",
    patch: { coding_handoff: { open_local_terminal: true } }, audit: null,
  })
  ui.dispatch({ type: "IMMEDIATE_SAVE_ACCEPTED", id: "settings-save:probe" })
  ui.dispatch({
    type: "SET_CONFIG_SNAPSHOT", id: "settings-save:probe", revision: "epoch:2",
    config: { ...ui.state().config, coding_handoff: { open_local_terminal: true } },
  })
  ui.renderClosedSettings()
  assert.equal(ui.state().settingsOpen, false)
  assert.equal(ui.state().immediateSave?.status, "confirmed")
  assert.equal(ui.state().config.coding_handoff.open_local_terminal, true)
})

test("ACP draft survives close, thread switch, rejection and a late response while editing another message", () => {
  const ui = harness()
  ui.prepare()
  const socket = ui.errorSocket()
  socket.send({ type: "acp.list", enabled: true, native_review: true, agents: [] })
  const goal = () => ui.rows(ui.renderPanel()).find(n => n.type === "textarea")
  const closeOpen = () => {
    ui.props.open = false
    ui.renderPanel()
    ui.props.open = true
    ui.renderPanel()
  }
  goal().props.onChange({target:{value:"保留中文任务"}})
  closeOpen()
  assert.equal(goal().props.value,"保留中文任务")
  const event = { type:"acp.session.event",thread_id:"thread-a",session_id:"run",agent_id:"fixture",state:"running",transport:"acp" }
  socket.send(event)
  const input = () => ui.rows(ui.renderPanel()).find(n => n.type === "input" && n.props.onKeyDown)
  const send = () => input().props.onKeyDown({key:"Enter",preventDefault(){}})
  input().props.onChange({target:{value:"原追问"}})
  closeOpen()
  assert.equal(input().props.value,"原追问")
  send()
  const operation = ui.messages.find(m => m.type === "acp.session.prompt")
  assert.ok(operation?.submission_id)
  socket.send({...operation, type:"acp.session.prompt.denied", error:"已拒绝", turn_outcome:"rejected"})
  const denied = "已拒绝本次追问，原会话仍可继续。"
  socket.send({...event, submission_id:operation.submission_id, error:denied, turn_outcome:"rejected"})
  assert.ok(textOf(ui.renderPanel()).includes(denied))
  assert.equal(input().props.value,"原追问")
  send()
  const retry = ui.messages.filter(m => m.type === "acp.session.prompt").at(-1)
  assert.notStrictEqual(operation.submission_id,retry.submission_id)
  input().props.onChange({target:{value:"下一条"}})
  socket.send({...operation, type:"acp.session.prompt.accepted"})
  socket.send({...retry, type:"acp.session.prompt.accepted"})
  socket.send({...event,submission_id:retry.submission_id})
  assert.equal(textOf(ui.renderPanel()).includes(denied),false)
  socket.send({...event, submission_id:retry.submission_id, turn_outcome:"completed"})
  assert.equal(textOf(ui.renderPanel()).includes(denied),false)
  assert.equal(input().props.value,"下一条")
  ui.dispatch({type:"SET_ACTIVE_THREAD",threadId:"thread-b"})
  ui.props.threadId="thread-b"
  assert.notStrictEqual(goal().props.value,"保留中文任务")
  ui.dispatch({type:"SET_ACTIVE_THREAD",threadId:"thread-a"})
  ui.props.threadId="thread-a"
  assert.equal(input().props.value,"下一条")
})

test("ACP draft follows recipient changes without reusing a grant, duplicate start or implicit retry", () => {
  const ui = harness()
  ui.prepare()
  const socket = ui.errorSocket()
  const agents = ["alpha","beta"].map(id => ({id,display_name:id,enabled:true,profile:"review_readonly",command:"",source:"config"}))
  ui.props.acpAgents = agents
  socket.send({type:"acp.list",enabled:true,native_review:true,agents})
  workspaceReply(ui,"/repo")
  const rows = () => ui.rows(ui.renderPanel())
  const disclosure = () => ui.rows(ui.checkbox(ui.renderPanel(),codingHandoffCopy.disclosureCheckbox)).find(n => n.type === "input")
  const start = () => rows().find(n => n.type === "button" && textOf(n) === codingHandoffCopy.ctaStartReview)
  const text = () => rows().find(n => n.type === "textarea").props
  text().onChange({target:{value:"  核对变更  "}})
  disclosure().props.onChange({target:{checked:true}})
  const stale = start().props.onClick
  rows().find(n => n.type === "select" && n.props.value === "alpha").props.onChange({target:{value:"beta"}})
  assert.equal(disclosure().props.checked,false)
  assert.equal(text().value,"  核对变更  ")
  stale()
  assert.equal(ui.messages.some(m => m.type === "acp.ui_start"),false)
  disclosure().props.onChange({target:{checked:true}})
  const submit = start().props.onClick
  submit(); submit()
  const requests = ui.messages.filter(m => m.type === "acp.ui_start")
  assert.equal(requests.length,1)
  assert.equal(requests[0].agent_id,"beta")
  assert.ok(requests[0].submission_id)
  assert.equal(text().value,"  核对变更  ")
  const denied = {...requests[0],type:"acp.ui_start.denied",session_id:"new",turn_outcome:"rejected",error:"user_denied"}
  const originalStatus = ui.state().processingStatus
  socket.send(denied)
  assert.ok(!textOf(ui.renderPanel()).includes("user_denied"))
  socket.send({...denied,type:"acp.session.event",state:"closed",transport:"acp"})
  assert.ok(!textOf(ui.renderPanel()).includes("user_denied"))
  assert.equal(ui.state().processingStatus,originalStatus)
  assert.equal(text().value,"  核对变更  ")
  assert.equal(disclosure().props.checked,false)
  disclosure().props.onChange({target:{checked:true}})
  start().props.onClick()
  const retry = ui.messages.filter(m => m.type === "acp.ui_start").at(-1)
  const second = {...retry,session_id:"second",state:"running",transport:"acp"}
  socket.send({...second,type:"acp.session.event",state:"offered"})
  socket.send({...second,type:"acp.ui_start.accepted"})
  socket.send({...second,type:"acp.session.event",turn_outcome:"completed"})
  assert.ok(!textOf(ui.renderPanel()).includes("已拒绝"))
  assert.equal(ui.state().processingStatus,originalStatus)
})

test("ACP draft reconciliation uses only same-thread exact receipts, with no auto-send on reopen or unlock", () => {
  const ui = harness()
  ui.prepare()
  const socket = ui.errorSocket()
  socket.send({type:"acp.list",enabled:true,native_review:true,agents:[]})
  socket.send({type:"acp.session.event",thread_id:"thread-a",session_id:"r",agent_id:"fixture",state:"running",transport:"acp"})
  const input = () => ui.rows(ui.renderPanel()).find(n => n.type === "input" && n.props.onKeyDown).props
  const send = () => input().onKeyDown({key:"Enter",preventDefault(){}})
  const prompts = () => ui.messages.filter(m => m.type === "acp.session.prompt")
  const status = () => ui.rows(ui.renderPanel()).find(n => n.props?.["data-acp-delivery"])?.props["data-acp-delivery"]
  input().onChange({target:{value:"先查文件"}})
  input().onKeyDown({key:"Enter",nativeEvent:{isComposing:true}})
  assert.equal(prompts().length,0)
  send()
  const op = prompts()[0]
  ui.callbacks[ui.messages.indexOf(op)]?.({ok:true})
  assert.equal(input().value,"先查文件")
  socket.send({...op,type:"acp.session.prompt.accepted"})
  assert.equal(status(),"accepted")
  assert.equal(input().value,"")
  ui.dispatch({type:"SET_CONNECTION",state:"disconnected"})
  assert.equal(input().value,"先查文件")
  ui.dispatch({type:"SET_CONNECTION",state:"connected"})
  assert.equal(status(),"unknown")
  send()
  assert.equal(prompts().length,1)
  const history = () => ui.messages.filter(m => m.type === "acp.sessions.list").at(-1)
  const receipt = {type:"acp.sessions.list_result",thread_id:"thread-a",request_id:history().request_id,status:"ok",
    rows:[],submission_receipts:[{submission_id:op.submission_id,turn_outcome:"completed"}]}
  socket.send({...receipt,thread_id:"other"})
  socket.send({...receipt,request_id:"old"})
  assert.equal(status(),"unknown")
  input().onChange({target:{value:"新追问"}})
  socket.send(receipt)
  assert.equal(status(),undefined)
  assert.equal(input().value,"新追问")
  send()
  ui.callbacks[ui.messages.indexOf(prompts()[1])]?.(undefined)
  assert.equal(status(),"unknown")
  socket.send({...receipt,request_id:history().request_id})
  assert.equal(status(),"unknown")
  ui.rows(ui.renderPanel()).find(n => n.type === "button" && textOf(n).includes("已核对原任务")).props.onClick()
  assert.equal(prompts().length,2)
  assert.equal(input().value,"新追问")
  assert.equal(status(),undefined)
})

test("ACP draft reopening a new sidebar restores outstanding text without resurrecting the previous target or consent", () => {
  const ui = harness()
  ui.prepare()
  ui.dispatch({type:"ACP_DRAFT_RESTORE",snapshot:[
    {threadId:"thread-a",sessionId:"",text:"初始任务",revision:1,approved:true,agent_id:"malformed"},
    {threadId:"thread-a",sessionId:"former",text:"",revision:1,
      submission:{id:"lost",text:"上一轮追问",revision:1,phase:"accepted"}},
    {threadId:"thread-b",sessionId:"",text:"其他对话内容",revision:1},
  ]})
  const panel = ui.renderPanel()
  assert.ok(textOf(panel).includes("上一轮追问"))
  assert.equal(textOf(panel).includes("其他对话内容"),false)
  assert.equal(ui.rows(panel).find(n => n.type === "textarea").props.value,"初始任务")
  assert.equal(ui.rows(panel).find(n => n.props?.["data-acp-delivery"]).props["data-acp-delivery"],"unknown")
  assert.equal(JSON.stringify(ui.state().codingDrafts).includes("malformed"),false)
  assert.equal(ui.messages.some(m => m.type === "acp.session.prompt" || m.type === "acp.ui_start"),false)
  ui.dispatch({type:"ACP_PAIRING_CHANGED"})
  assert.deepEqual(Object.keys(ui.state().codingDrafts),[])
  assert.equal(ui.state().codingHistory,null)
  assert.ok(!textOf(ui.renderPanel()).includes("上一轮追问"))
})

test("ACP blank panel accepts a draft with no model, then binds only the latest edit to the confirmed standalone thread", async () => {
  const ui = harness()
  ui.dispatch({type:"SET_CONNECTION",state:"connected"})
  ui.props.threadId = ""
  ui.props.workspaceRoot = ""
  ui.props.seedGoal = ""
  const socket = ui.errorSocket()
  socket.send({type:"acp.list",enabled:true,native_review:true,agents:[]})
  const rows = () => ui.rows(ui.renderPanel())
  const text = () => rows().find(n=>n.type==="textarea").props
  const create = () => rows().find(n=>n.type==="button" && textOf(n)==="新建对话并继续")
  text().onChange({target:{value:"无主模型也可起草"}})
  assert.equal(text().value,"无主模型也可起草")
  const click = create().props.onClick
  click(); click()
  const commands = ui.messages.filter(m=>m.type==="thread.create")
  assert.equal(commands.length,1)
  const id = commands[0].id
  assert.ok(!JSON.stringify(commands).includes("无主模型也可起草"))
  assert.equal(ui.state().activeThreadId,null)
  socket.send({type:"thread.created",id:"unrelated",thread:{id:"unrelated"}})
  assert.equal(ui.state().activeThreadId,null)
  text().onChange({target:{value:"等待创建期间继续写"}})
  socket.send({type:"thread.created",id,thread:{id,alias:"编程接力"}})
  await Promise.resolve()
  assert.equal(ui.state().activeThreadId,id)
  assert.equal(ui.state().codingCreatedThreadId,id)
  assert.equal(ui.state().navigationProjectId,null)
  assert.equal(ui.state().workspaceHints,null)
  ui.props.threadId = id
  assert.equal(text().value,"等待创建期间继续写")
  assert.equal(ui.messages.some(m=>m.type.startsWith("chat.") || m.type==="acp.ui_start" || m.type==="workspace.pick"),false)
})

function nativeTurnPanel() {
  const ui = harness()
  ui.prepare()
  const socket = ui.errorSocket()
  socket.send({type:"acp.list",enabled:true,native_review:true,agents:[]})
  const send = (patch:any) => socket.send({type:"acp.session.event",thread_id:"thread-a",session_id:"session-1",
    agent_id:"Test",submission_id:"task",state:"running",transport:"acp",...patch})
  const rows = () => ui.rows(ui.renderPanel())
  const title = () => rows().find(n => n.props?.["data-acp-phase"])
  const button = (name:string) => rows().find(n => n.type === "button" && textOf(n).includes(name))
  return {ui,send,title,button}
}

function reloadTurn(outcome:"unknown"|"completed" = "unknown") {
  const f = nativeTurnPanel(), {ui} = f
  const finished = outcome === "completed"
  const owner = {session_id:"session-1",thread_id:"thread-a",submission_id:"task",agent_id:"Test",mode:"review_readonly"}
  const row = {...owner,source:"live",observed_state:"running",history_status:"running",
    created_at:"2026-12-31T08:30:00.000Z",updated_at:"2026-12-31T08:30:30.000Z",...(finished ? {turn_outcome:"completed"} : {})}
  const current_turn = {...owner,type:"acp.session.event",transport:"acp",state:"running",
    ...(finished ? {acp_phase:"completed",turn_outcome:"completed",can_follow_up:true,process_retained:true}
      : {acp_phase:"permission",progress_tail:"请在桌面决定是否允许读取文件。"})}
  function request() {
    ui.renderPanel()
    return ui.messages.filter(m=>m.type==="acp.sessions.list").at(-1).request_id
  }
  function respond(request_id:string, patch:Record<string,unknown>={}) {
    const index = ui.messages.findIndex(m=>m.type==="acp.sessions.list" && m.request_id===request_id)
    assert.equal(ui.messages[index].include_current_workspace,true)
    ui.callbacks[index]!({type:"acp.sessions.list_result",request_id,status:"ok",rows:[row],current_turn,
      thread_id:owner.thread_id,current_workspace:"/shared",
      submission_receipts:[{submission_id:"task",turn_outcome:outcome}],...patch})
  }
  return {...f,row,current_turn,request,respond}
}

test("ACP live snapshot restores desktop permission and stop after a document reload, with no inferred grant or replay", () => {
  const {ui,title,button,request,respond,current_turn} = reloadTurn()
  ui.dispatch({type:"ACP_DRAFT_RESTORE",snapshot:[
    {threadId:"thread-a",sessionId:"",text:"",revision:1,submission:{id:"task",text:"原任务",phase:"accepted",revision:1}},
  ]})
  respond(request(),{current_turn:{...current_turn,terminal_command_line:"never-copy",timeline:[{path:"never-copy"}]}})
  assert.equal(title().props["data-acp-phase"],"permission")
  assert.match(textOf(title()),/桌面确认工具权限.*「待审批」.*文件路径.*本次读取/)
  assert.doesNotMatch(textOf(title()),/请在桌面决定是否允许读取文件/)
  assert.ok(!textOf(ui.renderPanel()).includes("已核对原任务"))
  assert.ok(!JSON.stringify(ui.state().codingSessionsById).includes("never-copy"))
  assert.ok(!JSON.stringify(ui.state().codingHistory).includes("submission_id"))
  assert.ok(!ui.messages.some(m=>m.type==="acp.ui_start" || m.type==="acp.session.prompt"))
  button("停止本轮").props.onClick()
  assert.equal(ui.messages.find(m=>m.type==="acp.session.cancel").submission_id,"task")
})

test("ACP live snapshot restores the rejected follow-up and ending the retry keeps the next draft separate from chat", () => {
  const {ui,title,button,request,respond,send} = reloadTurn("completed")
  ui.props.seedGoal = ""
  ui.props.messages = [{role:"user",content:"上一条普通对话"},{role:"assistant",content:"回复"}]
  ui.dispatch({type:"ACP_DRAFT_RESTORE",snapshot:[
    {threadId:"thread-a",sessionId:"session-1",text:"追问保留",revision:2,
      submission:{id:"later",text:"追问保留",revision:2,phase:"rejected"}},
  ]})
  respond(request())
  assert.equal(title().props["data-acp-follow-up"],true)
  const input = ui.rows(ui.renderPanel()).find(n=>n.type==="input" && n.props.onKeyDown)
  assert.equal(input.props.value,"追问保留")
  assert.equal(button("发送").props.disabled,false)
  assert.ok(!ui.messages.some(m=>m.type==="acp.session.prompt"))
  button("发送").props.onClick()
  const retry = ui.messages.find(m=>m.type==="acp.session.prompt")
  send({...retry,type:"acp.ui_start.accepted"})
  const submission_id = retry.submission_id
  send({submission_id,acp_phase:"working"})
  const composer = () => ui.rows(ui.renderPanel()).find(n=>n.type==="input" && n.props.onKeyDown).props
  composer().onChange({target:{value:"尚未发送的下一条"}})
  send({submission_id,acp_phase:"completed",turn_outcome:"completed",process_retained:true,can_follow_up:true})
  ui.props.open=false; ui.renderPanel(); ui.props.open=true; ui.renderPanel()
  send({submission_id,acp_phase:"ended",state:"closed",process_retained:false,can_follow_up:false})
  assert.equal(composer().value,"尚未发送的下一条")
  assert.ok(button("更换"))
  const task = () => ui.rows(ui.renderPanel()).find(n=>n.type==="textarea").props
  assert.equal(task().value,"")
  button("使用上一条消息").props.onClick()
  assert.equal(task().value,"上一条普通对话")
  assert.equal(composer().value,"尚未发送的下一条")
  assert.equal(button("使用上一条消息"),undefined)
  assert.equal(ui.messages.filter(m=>m.type==="acp.session.prompt").length,1)
  assert.ok(!ui.messages.some(m=>m.type==="acp.ui_start"))
})

test("ACP ordinary opening never seeds a chat message, explicit handoff still respects a typed task", () => {
  const {ui,button} = nativeTurnPanel()
  ui.props.open=false; ui.renderPanel(); ui.props.open=true
  ui.props.seedGoal = ""
  ui.props.messages = [{role:"user",content:"只留在聊天"}]
  const task = () => ui.rows(ui.renderPanel()).find(n=>n.type==="textarea").props
  ui.renderPanel()
  assert.equal(task().value,"")
  assert.ok(button("使用上一条消息"))
  assert.ok(!JSON.stringify(ui.state().codingDrafts).includes("只留在聊天"))
  ui.props.open=false; ui.renderPanel(); ui.props.open=true
  ui.props.seedGoal="用户主动派给终端的消息"
  ui.renderPanel()
  assert.equal(task().value,ui.props.seedGoal)
  task().onChange({target:{value:"我已修改"}})
  ui.props.open=false; ui.renderPanel(); ui.props.open=true
  ui.props.seedGoal="另一条消息"
  ui.renderPanel()
  assert.equal(task().value,"我已修改")
  assert.equal(button("使用上一条消息"),undefined)
})

test("ACP workspace comes only from this document's live query and is cleared on expiry without replay", () => {
  const {ui,button}=nativeTurnPanel()
  const agent = {...ui.props.acpAgents[0],source:"config"}
  ui.props.acpAgents=[agent]
  const consent = () => ui.rows(ui.checkbox(ui.renderPanel(),codingHandoffCopy.disclosureCheckbox)).find(n=>n.type==="input")
  // A saved project in thread.list is never an active ACP grant.
  assert.ok(button("选择…"))
  workspaceReply(ui,"/private/current")
  assert.ok(button("更换"))
  assert.equal(consent().props.checked,false)
  assert.equal(ui.state().codingWorkspace.root,"/private/current")
  assert.ok(!JSON.stringify([ui.state().codingHistory,ui.state().threads,ui.state().codingDrafts]).includes("/private/current"))
  consent().props.onChange({target:{checked:true}})
  assert.equal(consent().props.checked,true)
  ui.props.open=false; ui.renderPanel(); ui.props.open=true
  workspaceReply(ui,null)
  assert.ok(button("选择…"))
  assert.equal(consent().props.checked,false)
  assert.ok(!ui.messages.some(m=>["workspace.pick","acp.ui_start","acp.session.prompt"].includes(m.type)))
})

test("native ACP picks a workspace before disclosure and keeps edits until an explicit start", () => {
  const {ui,button} = nativeTurnPanel()
  const agent = {...ui.props.acpAgents[0],source:"config"}
  ui.props.acpAgents = [agent]
  const task = () => ui.rows(ui.renderPanel()).find(n => n.type === "textarea").props
  const disclosure = () => ui.rows(ui.checkbox(ui.renderPanel(),codingHandoffCopy.disclosureCheckbox))
    .find(n => n.type === "input").props
  const requests = () => ui.messages.filter(m => m.type === "acp.ui_start")
  const pick = () => ui.messages.filter(m => m.type === "workspace.pick").at(-1)
  const finish = (patch:object) => {
    const request = pick()
    ui.callbacks[ui.messages.indexOf(request)]?.({...request,type:"workspace.pick_result",...patch})
  }

  task().onChange({target:{value:""}})
  assert.equal(disclosure().disabled,true)
  assert.ok(button("选择…"))
  assert.equal(button("选择工作区…").props.disabled,false)
  assert.equal(button(codingHandoffCopy.ctaStartReview),undefined)
  button("选择工作区…").props.onClick()
  assert.equal(pick().thread_id,"thread-a")
  assert.equal(pick().goal,undefined)
  assert.equal(pick().cloud_disclosure_accepted,undefined)
  assert.equal(button("正在选择工作区…").props.disabled,true)
  task().onChange({target:{value:"选目录期间新写的任务"}})
  finish({cancelled:true})
  assert.equal(task().value,"选目录期间新写的任务")
  assert.ok(textOf(ui.renderPanel()).includes("已取消选择工作目录"))
  assert.equal(disclosure().disabled,true)
  button("选择工作区…").props.onClick()
  finish({path:"/chosen"})
  assert.ok(button("更换"))
  assert.equal(task().value,"选目录期间新写的任务")
  assert.equal(disclosure().checked,false)
  assert.equal(button(codingHandoffCopy.ctaStartReview).props.disabled,true)
  task().onChange({target:{value:"  "}})
  assert.equal(disclosure().disabled,true)
  task().onChange({target:{value:"原任务"}})
  assert.equal(disclosure().disabled,false)
  disclosure().onChange({target:{checked:true}})
  const oldStart = button(codingHandoffCopy.ctaStartReview).props.onClick
  task().onChange({target:{value:"最终确认的任务"}})
  assert.equal(disclosure().checked,false)
  oldStart()
  assert.equal(requests().length,0)
  disclosure().onChange({target:{checked:true}})
  button(codingHandoffCopy.ctaStartReview).props.onClick()
  assert.equal(requests().length,1)
  assert.equal(requests()[0].workspace_root,"/chosen")
  assert.equal(requests()[0].goal,"最终确认的任务")
  assert.equal(requests()[0].cloud_disclosure_accepted,true)
})

test("native ACP workspace action respects an outstanding confirmation and late picks cannot move drafts", () => {
  const {ui,button} = nativeTurnPanel()
  const agent = {...ui.props.acpAgents[0],source:"config"}
  ui.props.acpAgents = [agent]
  const task = () => ui.rows(ui.renderPanel()).find(n => n.type === "textarea").props
  task().onChange({target:{value:"只属于 A 的问题"}})
  ui.dispatch({type:"ADD_SECURITY_CONFIRMATION",request:{confirmation_id:"gate"}})
  assert.equal(button("选择工作区…").props.disabled,true)
  ui.dispatch({type:"REMOVE_SECURITY_CONFIRMATION",confirmationId:"gate"})
  button("选择工作区…").props.onClick()
  const request = ui.messages.filter(m => m.type === "workspace.pick").at(-1)
  ui.props.threadId = "thread-b"
  ui.dispatch({type:"SET_ACTIVE_THREAD",threadId:"thread-b"})
  task().onChange({target:{value:"只属于 B 的问题"}})
  ui.callbacks[ui.messages.indexOf(request)]?.({...request,type:"workspace.pick_result",path:"/private-a"})
  assert.equal(task().value,"只属于 B 的问题")
  assert.ok(button("选择工作区…"))
  assert.equal(button("更换"),undefined)
  ui.props.threadId = "thread-a"
  ui.dispatch({type:"SET_ACTIVE_THREAD",threadId:"thread-a"})
  assert.equal(task().value,"只属于 A 的问题")
  assert.ok(!ui.messages.some(m=>["acp.ui_start","acp.session.prompt"].includes(m.type)))
})

test("ACP real side-panel sends its own Chrome window for private history and folder picker", async () => {
  const {ui,button}=nativeTurnPanel()
  ui.mockCurrentWindow(54)
  button("选择…").props.onClick()
  await Promise.resolve()
  const requests = ui.messages.filter(m=>["acp.sessions.list","workspace.pick"].includes(m.type))
  assert.equal(requests.length,2)
  assert.ok(requests.every(m=>m.acp_window_id===54))
  assert.ok(ui.messages.filter(m=>m.type==="thread.list").every(m=>!m.include_current_workspace && !m.acp_window_id))
})

test("ACP late workspace results cannot override a new picker, a different selection or a reconnected browser", () => {
  const {ui,button}=nativeTurnPanel()
  const latest = () => ui.messages.filter(m=>m.type==="acp.sessions.list").at(-1)
  button("选择…").props.onClick()
  const old=latest()
  const pick=ui.messages.filter(m=>m.type==="workspace.pick").at(-1)
  assert.equal(pick.native_acp,true)
  ui.callbacks[ui.messages.indexOf(pick)]?.({...pick,type:"workspace.pick_result",path:"/new"})
  workspaceReply(ui,"/obsolete",old)
  assert.equal(ui.state().codingWorkspace.root,"/new")
  ui.props.open=false; ui.renderPanel(); ui.props.open=true; ui.renderPanel()
  const beforeDisconnect=latest()
  ui.dispatch({type:"SET_CONNECTION",state:"disconnected"})
  assert.equal(ui.state().codingWorkspace,undefined)
  ui.dispatch({type:"SET_CONNECTION",state:"connected"})
  ui.renderPanel()
  workspaceReply(ui,"/obsolete",beforeDisconnect)
  assert.ok(button("选择…"))
  const beforeSwitch=latest()
  ui.dispatch({type:"SET_ACTIVE_THREAD",threadId:"thread-b"})
  ui.dispatch({type:"SET_ACTIVE_THREAD",threadId:"thread-a"})
  workspaceReply(ui,"/obsolete",beforeSwitch)
  assert.ok(button("选择…"))
  workspaceReply(ui,"/current")
  assert.ok(button("更换"))
  ui.dispatch({type:"ACP_PAIRING_CHANGED"})
  assert.equal(ui.state().codingWorkspace,undefined)
  assert.ok(!ui.messages.some(m=>["acp.ui_start","acp.session.prompt"].includes(m.type)))
})

test("ACP history alone, mismatched live frames and terminal receipts never resurrect controls", () => {
  const {ui,title,request,respond,row,current_turn} = reloadTurn()
  for (const patch of [
    {current_turn:undefined}, {rows:[]}, {current_turn:{...current_turn,thread_id:"other"}},
    {current_turn:{...current_turn,session_id:"other"}}, {current_turn:{...current_turn,submission_id:"other"}},
    {current_turn:{...current_turn,agent_id:"someone"}}, {current_turn:{...current_turn,mode:"propose_diff"}},
    {rows:[{...row,source:"history",history_status:"interrupted"}]},
    {submission_receipts:[{submission_id:"task",turn_outcome:"stopped"}]},
  ]) {
    ui.props.open = false; ui.renderPanel(); ui.props.open = true
    respond(request(),patch)
    assert.equal(title(),undefined)
    assert.equal(ui.state().codingHistory.pending,false)
  }
})

test("ACP stale snapshot cannot replace a newer event or revive a stale connection", () => {
  const {ui,title,send,request,respond} = reloadTurn()
  const before = request()
  send({acp_phase:"working"})
  ui.dispatch({type:"SET_CONNECTION",state:"disconnected"})
  ui.dispatch({type:"SET_CONNECTION",state:"connected"})
  const current = request()
  respond(before)
  assert.equal(title().props["data-acp-phase"],"unknown")
  respond(current)
  assert.equal(title().props["data-acp-phase"],"permission")
  ui.props.open=false; ui.renderPanel(); ui.props.open=true
  const late = request()
  send({state:"offered",submission_id:"new"})
  send({acp_phase:"working",submission_id:"new"})
  respond(late)
  assert.equal(title().props["data-acp-phase"],"working")
  assert.equal(ui.state().codingSessionsById["session-1"].nativeTurn.submissionId,"new")
})

test("ACP conversation keeps submitted questions and scoped actions alongside the same follow-up composer", () => {
  const {ui,send,title} = nativeTurnPanel()
  const rows = () => ui.rows(ui.renderPanel())
  const input = () => rows().find(n=>n.type==="input" && n.props.onKeyDown).props
  const rounds = () => rows().filter(n=>n.props?.["data-acp-round"])
  ui.dispatch({type:"ACP_DRAFT_SUBMIT",threadId:"thread-a",sessionId:"",submissionId:"task",text:"核对折扣"})
  send({state:"offered",goal:"不可信的任务回显"})
  send({acp_phase:"working",progress_tail:"工具 1 · 读取文件 · 执行中"})
  send({acp_phase:"completed",turn_outcome:"completed",process_retained:true,can_follow_up:true,
    progress_tail:"工具 1 · 读取文件 · 已完成\n结果仅在桌面显示。",
    handback:"隐藏结果",timeline:[{kind:"tool",path:"/private/file"}]})
  assert.equal(rounds().length,1)
  assert.match(textOf(rounds()[0]),/核对折扣/)
  assert.doesNotMatch(textOf(title()),/核对折扣|不可信的任务回显|隐藏结果|private/)
  input().onChange({target:{value:"同一文件在哪行？"}})
  input().onKeyDown({key:"Enter",preventDefault(){}})
  const sent = ui.messages.filter(m=>m.type==="acp.session.prompt")
  assert.equal(sent.length,1)
  assert.equal(sent[0].text,"同一文件在哪行？")
  assert.doesNotMatch(JSON.stringify(sent),/核对折扣|读取文件|隐藏结果/)
  const id = sent[0].submission_id
  send({state:"offered",submission_id:id})
  input().onChange({target:{value:"下一条草稿"}})
  send({state:"offered",submission_id:id})
  send({acp_phase:"completed",turn_outcome:"completed",submission_id:id,process_retained:true,can_follow_up:true})
  assert.equal(input().value,"下一条草稿")
  assert.equal(rounds().length,2)
  assert.match(textOf(rounds()[0]),/核对折扣.*本轮已完成.*读取文件 · 已完成/)
  assert.match(textOf(rounds()[1]),/同一文件在哪行/)
  assert.doesNotMatch(textOf(rounds()),/执行中|下一条草稿|不可信的任务回显|隐藏结果|private|结果仅在桌面/)
  const rendered = rows()
  const composer = rendered.findIndex(n=>n.type==="input" && n.props.onKeyDown)
  assert.ok(composer > rendered.findIndex(n=>n.props?.["data-acp-phase"]))
  assert.ok(composer < rendered.findIndex(n=>n.props?.["data-acp-history"]))
  ui.props.open = false; ui.renderPanel(); ui.props.open = true
  assert.equal(rounds().length,2)
  send({state:"offered",submission_id:"elsewhere",session_id:"other",goal:"另一个侧栏"})
  const select = (sessionId:string) => ui.dispatch({type:"ACP_SELECT_SESSION",threadId:"thread-a",
    sessionId,threadRevision:ui.state().activeThreadSelectionRevision})
  select("other")
  assert.equal(rounds().length,0)
  select("session-1")
  assert.equal(rounds().length,2)
  assert.equal(input().value,"下一条草稿")
  assert.equal(ui.messages.filter(m=>m.type==="acp.session.prompt").length,1)
})

test("ACP turn UI confines permission to desktop, replaces duplicate tool summaries and waits past cancellation ACK", () => {
  const {ui,send,title,button} = nativeTurnPanel()
  send({state:"offered",progress_tail:"请在桌面「工作资源 → 程序与工具」确认本次运行。"})
  assert.equal(title().props["data-acp-phase"],"approval")
  assert.match(textOf(title()),/「待审批」.*工作目录/)
  assert.doesNotMatch(textOf(title()),/工作资源/)
  send({acp_phase:"starting"})
  assert.equal(title().props["data-acp-phase"],"starting")
  for (let index=0;index<2;index++) {
    send({acp_phase:"working",progress_tail:"工具 1 · 读取中", timeline:[{kind:"tool",label:"隐藏参数",path:"/hidden/path"}],
      handback:"原件正文"})
  }
  assert.equal(textOf(ui.renderPanel()).split("工具 1 · 读取中").length,2)
  assert.doesNotMatch(textOf(ui.renderPanel()),/隐藏参数|hidden\/path|原件正文/)
  send({acp_phase:"permission",progress_tail:"请在桌面「待审批」核对"})
  assert.match(textOf(title()),/桌面确认工具权限/)
  assert.match(textOf(title()),/「待审批」.*文件路径.*本次读取/)
  assert.equal(textOf(title()).split("待审批").length,2)
  assert.equal(button("批准"),undefined)
  button("停止本轮").props.onClick()
  assert.equal(ui.messages.find(m=>m.type==="acp.session.cancel").submission_id,"task")
  assert.equal(title().props["data-acp-phase"],"stopping")
  assert.equal(button("正在停止").props.disabled,true)
  send({type:"acp.session.cancel.ack",submission_id:"other"})
  assert.equal(ui.state().codingSessionsById["session-1"].stopAccepted,false)
  send({type:"acp.session.cancel.ack"})
  assert.match(textOf(title()),/桌面已受理/)
  assert.doesNotMatch(textOf(ui.renderPanel()),/已停止|本轮已完成/)
  send({acp_phase:"working",progress_tail:"迟到的工具更新"})
  assert.equal(title().props["data-acp-phase"],"stopping")
  send({acp_phase:"stopped",turn_outcome:"stopped",state:"closed"})
  assert.match(textOf(title()),/本轮已停止/)
  assert.equal(button("正在停止"),undefined)
  send({type:"acp.session.cancel.ack"})
  assert.equal(title().props["data-acp-phase"],"stopped")
})

test("ACP turn UI keeps successful follow-up distinct from execution and explicit session end", () => {
  const {ui,send,title,button} = nativeTurnPanel()
  send({acp_phase:"completed",turn_outcome:"completed",process_retained:true,can_follow_up:true})
  assert.equal(title().props["data-acp-follow-up"],true)
  assert.match(textOf(title()),/本轮已完成，可继续追问/)
  assert.doesNotMatch(textOf(ui.renderPanel()),/运行中|本会话继续运行/)
  button("结束会话").props.onClick()
  send({type:"acp.session.cancel.ack"})
  assert.equal(title().props["data-acp-phase"],"stopping")
  send({acp_phase:"ended",state:"closed",process_retained:false,can_follow_up:false})
  assert.equal(title().props["data-acp-follow-up"],false)
  assert.match(textOf(title()),/会话已结束/)
  assert.equal(button("结束会话"),undefined)
  assert.equal(button("发送").props.disabled,true)
})

test("ACP end remains bound to the retained process after a rejected follow-up and a stale button cannot stop a new turn", () => {
  const {ui,send,button} = nativeTurnPanel()
  send({acp_phase:"completed",turn_outcome:"completed",process_retained:true,can_follow_up:true})
  const stale = button("结束会话").props.onClick
  send({state:"offered",submission_id:"second"})
  send({acp_phase:"working",submission_id:"second"})
  ui.renderPanel()
  stale()
  assert.equal(ui.messages.some(m=>m.type==="acp.session.cancel"),false)
  send({acp_phase:"completed",turn_outcome:"rejected",submission_id:"second",retained_submission_id:"task",process_retained:true,can_follow_up:true})
  button("结束会话").props.onClick()
  assert.equal(ui.messages.find(m=>m.type==="acp.session.cancel").submission_id,"task")
})

test("ACP turn reconnect resolves only its own outcome without restoring process controls", () => {
  const {ui,send,title,button} = nativeTurnPanel()
  ui.dispatch({type:"ACP_DRAFT_SUBMIT",threadId:"thread-a",sessionId:"",submissionId:"task",text:"只检查标题"})
  send({acp_phase:"working",progress_tail:"正在准备工具\n工具 1 · 读取文件 · 执行中"})
  const conversation = () => textOf(ui.rows(ui.renderPanel()).find(n=>n.props?.["data-acp-conversation"]))
  ui.dispatch({type:"SET_CONNECTION",state:"disconnected"})
  assert.equal(title().props["data-acp-phase"],"unknown")
  assert.match(conversation(),/只检查标题.*读取文件 · 结果未确认/)
  assert.doesNotMatch(textOf(ui.renderPanel()),/此会话已结束/)
  assert.equal(button("停止本轮"),undefined)
  ui.dispatch({type:"SET_CONNECTION",state:"connected"})
  assert.equal(title().props["data-acp-phase"],"unknown")
  const list = ui.messages.filter(m => m.type === "acp.sessions.list").at(-1)
  send({type:"acp.sessions.list_result",request_id:list.request_id,status:"ok", rows:[],
    submission_receipts:[{submission_id:"other",turn_outcome:"failed"},{submission_id:"task",turn_outcome:"completed"}]})
  assert.equal(title().props["data-acp-phase"],"completed")
  assert.equal(title().props["data-acp-follow-up"],false)
  assert.equal(button("结束会话"),undefined)
  assert.match(conversation(),/只检查标题.*读取文件 · 结果未确认/)
  assert.equal(ui.messages.some(m=>m.type==="acp.ui_start" || m.type==="acp.session.prompt"),false)
  assert.doesNotMatch(textOf(ui.renderPanel()),/正在准备工具|可继续追问/)
})

test("ACP turn UI does not call a refusal, empty response or uncertain exit a success", () => {
  for(const [phase,outcome] of [["denied","failed"],["failed","failed"],["unknown","unknown"]]) {
    const {ui,send,title} = nativeTurnPanel()
    send({acp_phase:phase,turn_outcome:outcome,state:"closed",error:phase === "failed" ? "助手未返回内容" : undefined})
    assert.equal(title().props["data-acp-phase"],phase)
    assert.equal(title().props["data-acp-follow-up"],false)
    assert.doesNotMatch(textOf(ui.renderPanel()),/本轮已完成| · 已完成|可继续追问/)
    if (phase === "failed") assert.match(textOf(ui.renderPanel()),/助手未返回内容/)
  }
})

test("the coding panel local terminal waits for an authoritative snapshot", () => {
  const ui = harness()
  const view = ui.prepare()
  const input = ui.terminalInput(view)
  assert.ok(input, "local terminal checkbox")
  input.props.onChange({ target: { checked: true } })
  const gaps: string[] = []
  if (ui.state().config.coding_handoff?.open_local_terminal !== false) gaps.push("config changed before a snapshot")
  const again = ui.renderPanel()
  if (ui.terminalInput(again)?.props.checked !== false) gaps.push("checkbox left the snapshot")
  const index = ui.messages.findIndex(message => message?.type === "config.set" && message.config?.coding_handoff)
  gaps.push(...receiptGaps(ui, index))
  if (typeof ui.callbacks[index] !== "function") gaps.push("authoritative confirmation did not run")
  else {
    ui.callbacks[index]!({ ok: true })
    ui.renderPanel()
    ui.renderClosedSettings()
    if (ui.state().config.coding_handoff.open_local_terminal !== false) gaps.push("transport ok changed config")
    if (ui.state().immediateSave?.status !== "accepted") gaps.push(`accepted status=${ui.state().immediateSave?.status}`)
    ui.dispatch({
      type: "SET_CONFIG_SNAPSHOT", id: ui.messages[index].id, revision: "epoch:2",
      config: { ...ui.state().config, coding_handoff: { ...ui.state().config.coding_handoff, open_local_terminal: true } },
    })
    ui.renderClosedSettings()
    const confirmed = ui.renderPanel()
    if (ui.state().immediateSave?.status !== "confirmed") gaps.push(`confirmed status=${ui.state().immediateSave?.status}`)
    if (ui.terminalInput(confirmed)?.props.checked !== true) gaps.push("confirmed checkbox stayed off")
    if (ui.state().settingsOpen !== false) gaps.push("settings opened by the panel receipt")
  }
  assert.deepEqual(gaps, [])
})

test("a refused coding panel terminal click stays on the snapshot and is visible", () => {
  const ui = harness()
  const input = ui.terminalInput(ui.prepare())
  assert.ok(input)
  ui.setLastError({ message: "扩展通道不可用" })
  input.props.onChange({ target: { checked: true } })
  const gaps: string[] = []
  if (ui.state().config.coding_handoff?.open_local_terminal !== false) gaps.push("config changed after lastError")
  const index = ui.messages.findIndex(message => message?.type === "config.set" && message.config?.coding_handoff)
  if (typeof ui.callbacks[index] !== "function") gaps.push("lastError has no receipt callback")
  else ui.callbacks[index]!({ ok: false, error: "不应被读取" })
  const view = ui.renderPanel()
  if (!textOf(view).includes("扩展通道不可用")) gaps.push("lastError is not visible on the panel")
  if (ui.terminalInput(view)?.props.checked !== false) gaps.push("checkbox left the snapshot")
  assert.deepEqual(gaps, [])
})

test("disconnect and a matching error recover the coding panel request without touching the main save", () => {
  const ui = harness()
  ui.prepare()
  ui.dispatch({ type: "BEGIN_SETTINGS_DRAFT" })
  ui.dispatch({ type: "BEGIN_SETTINGS_SAVE", submission: { id: "settings-save:main", revision: "epoch:1", patch: { temperature: 0.2 }, generations: { temperature: 1 } } })
  const input = ui.terminalInput(ui.renderPanel())
  assert.ok(input)
  input.props.onChange({ target: { checked: true } })
  const gaps: string[] = []
  if (ui.state().settingsSave.pending?.id !== "settings-save:main") gaps.push("main save pending changed")
  if (ui.state().config.coding_handoff?.open_local_terminal !== false) gaps.push("config changed before disconnect recovery")
  const index = ui.messages.findIndex(message => message?.type === "config.set" && message.config?.coding_handoff)
  gaps.push(...receiptGaps(ui, index))
  if (typeof ui.callbacks[index] !== "function") gaps.push("disconnect recovery did not run")
  else {
    ui.callbacks[index]!({ ok: true })
    ui.dispatch({ type: "SET_CONNECTION", state: "disconnected" })
    const dropped = ui.renderPanel()
    if (ui.state().immediateSave?.status !== "unknown") gaps.push(`disconnect status=${ui.state().immediateSave?.status}`)
    if (ui.state().settingsSave.status !== "unknown") gaps.push(`main disconnect status=${ui.state().settingsSave.status}`)
    if (!textOf(dropped).includes("连接已断开")) gaps.push("disconnect is not visible on the panel")
    if (ui.state().config.coding_handoff?.open_local_terminal !== false) gaps.push("disconnect kept an optimistic value")
  }
  const rejected = harness()
  rejected.prepare()
  rejected.dispatch({ type: "BEGIN_SETTINGS_DRAFT" })
  rejected.dispatch({ type: "BEGIN_SETTINGS_SAVE", submission: { id: "settings-save:main", revision: "epoch:1", patch: { temperature: 0.2 }, generations: { temperature: 1 } } })
  const rejectedInput = rejected.terminalInput(rejected.renderPanel())
  assert.ok(rejectedInput)
  rejectedInput.props.onChange({ target: { checked: true } })
  const rejectedIndex = rejected.messages.findIndex(message => message?.type === "config.set" && message.config?.coding_handoff)
  if (typeof rejected.messages[rejectedIndex]?.id !== "string") gaps.push("matching error recovery did not run")
  else {
    if (typeof rejected.callbacks[rejectedIndex] === "function") rejected.callbacks[rejectedIndex]!({ ok: true })
    rejected.errorSocket().send({ type: "error", id: rejected.messages[rejectedIndex].id, error: "这次写入被拒绝" })
    const view = rejected.renderPanel()
    if (rejected.state().immediateSave?.status !== "unknown") gaps.push(`error status=${rejected.state().immediateSave?.status}`)
    if (rejected.state().settingsSave.pending?.id !== "settings-save:main") gaps.push("matching error changed the main save")
    if (!textOf(view).includes("这次写入被拒绝")) gaps.push("matching error is not visible on the panel")
    rejected.errorSocket().send({ type: "error", id: "settings-save:someone-else", error: "别的请求失败" })
    if (textOf(rejected.renderPanel()).includes("别的请求失败")) gaps.push("unmatched error became visible")
  }
  assert.deepEqual(gaps, [])
})

test("a coding panel click does not replace an in-flight immediate save or its audit", () => {
  const ui = harness()
  ui.prepare()
  const audit = { id: "audit-1", ts: "t", level: "info", tool_name: "allow_all_schemes", action: "changed", risk_level: "low", risk_score: 0, source: "ui_phrase_confirmed", message: "已关闭协议解锁" }
  ui.dispatch({ type: "BEGIN_IMMEDIATE_SAVE", id: "settings-save:inflight", revision: "epoch:1", patch: { allow_all_schemes: false }, audit })
  ui.dispatch({ type: "ADD_SECURITY_AUDIT", entry: audit })
  const input = ui.terminalInput(ui.renderPanel())
  assert.ok(input)
  const before = ui.messages.length
  input.props.onChange({ target: { checked: true } })
  const gaps: string[] = []
  if (ui.state().immediateSave?.id !== "settings-save:inflight") gaps.push("in-flight immediate save was replaced")
  if (ui.state().immediateSave?.audit?.message !== "已关闭协议解锁") gaps.push("in-flight audit was lost")
  if (ui.state().securityAuditLog.length !== 1) gaps.push(`audit log=${ui.state().securityAuditLog.length}`)
  if (ui.state().config.coding_handoff?.open_local_terminal !== false) gaps.push("config changed while another immediate save was in flight")
  if (ui.messages.slice(before).some(message => message?.type === "config.set")) gaps.push("panel sent config.set while another immediate save was in flight")
  if (!textOf(ui.renderPanel()).includes("上一次设置还在等待确认")) gaps.push("rejected click is not visible")
  assert.deepEqual(gaps, [])
})

test("an unknown terminal save can be retried with a new id", () => {
  const ui = harness()
  const first = ui.terminalInput(ui.prepare())
  assert.ok(first)
  first.props.onChange({ target: { checked: true } })
  const index = ui.messages.findIndex(message => message?.type === "config.set" && message.config?.coding_handoff)
  assert.equal(typeof ui.callbacks[index], "function")
  ui.callbacks[index]!({ ok: false, error: "写入失败" })
  const failed = ui.renderPanel()
  assert.equal(ui.state().immediateSave?.status, "unknown")
  assert.equal(textOf(failed).includes("写入失败"), true)
  const retry = ui.terminalInput(failed)
  assert.ok(retry)
  const before = ui.messages.length
  retry.props.onChange({ target: { checked: true } })
  const again = ui.messages.slice(before).filter(message => message?.type === "config.set")
  assert.equal(again.length, 1)
  assert.ok(again[0].id !== ui.messages[index].id)
  assert.match(again[0].id, /^settings-save:[A-Za-z0-9_-]+$/)
  const callback = ui.callbacks[ui.messages.lastIndexOf(again[0])]
  assert.equal(typeof callback, "function")
  callback!({ ok: true })
  assert.equal(ui.state().immediateSave?.status, "accepted")
  ui.dispatch({
    type: "SET_CONFIG_SNAPSHOT", id: again[0].id, revision: "epoch:2",
    config: { ...ui.state().config, coding_handoff: { open_local_terminal: true } },
  })
  ui.renderClosedSettings()
  const confirmed = ui.renderPanel()
  assert.equal(ui.state().immediateSave?.status, "confirmed")
  assert.equal(ui.terminalInput(confirmed)?.props.checked, true)
  assert.equal(textOf(confirmed).includes("写入失败"), false)
})

test("no revision and a dropped connection do not send a terminal config.set", () => {
  const offline = harness()
  offline.prepare()
  offline.dispatch({ type: "SET_CONNECTION", state: "disconnected" })
  offline.dispatch({ type: "SET_CONNECTION", state: "connected" })
  assert.equal(offline.state().connectionState, "connected")
  assert.equal(offline.state().configRevision, null)
  const before = offline.messages.length
  const input = offline.terminalInput(offline.renderPanel())
  assert.ok(input)
  input.props.onChange({ target: { checked: true } })
  assert.equal(offline.messages.slice(before).some(message => message?.type === "config.set"), false)
  assert.equal(textOf(offline.renderPanel()).includes("没有发送"), true)
  assert.equal(offline.state().config.coding_handoff?.open_local_terminal, false)

  const dropped = harness()
  dropped.prepare()
  dropped.dispatch({ type: "SET_CONNECTION", state: "disconnected" })
  const droppedBefore = dropped.messages.length
  const droppedInput = dropped.terminalInput(dropped.renderPanel())
  assert.ok(droppedInput)
  droppedInput.props.onChange({ target: { checked: true } })
  assert.equal(dropped.messages.slice(droppedBefore).some(message => message?.type === "config.set"), false)
  assert.equal(dropped.state().config.coding_handoff?.open_local_terminal, false)
})

test("another immediate save error is not shown as the terminal switch", () => {
  const ui = harness()
  ui.prepare()
  ui.dispatch({ type: "BEGIN_IMMEDIATE_SAVE", id: "settings-save:other", revision: "epoch:1", patch: { allow_all_schemes: false }, audit: null })
  ui.dispatch({ type: "SETTINGS_SAVE_UNKNOWN", id: "settings-save:other", error: "协议解锁失败" })
  const view = ui.renderPanel()
  assert.equal(textOf(view).includes("协议解锁失败"), false)
  assert.equal(ui.terminalInput(view)?.props.checked, false)
})

test("a settings terminal request and the next panel click do not overwrite each other", () => {
  const ui = harness()
  ui.prepare()
  ui.dispatch({ type: "SET_SETTINGS_OPEN", open: true })
  const settings = ui.renderClosedSettings()
  const section = ui.rows(settings).find((node: any) => node.type?.name === "CodingHandoffSettingsSection")
  assert.ok(section, "settings coding section")
  section.props.onToggleOpenLocalTerminal(true)
  assert.equal(ui.configSets().length, 0, "editing does not submit before 保存")
  const updated = ui.renderClosedSettings()
  const save = ui.rows(updated).find((node: any) => node.type === "button" && node.props.className === "cm-settings-save")
  assert.ok(save && !save.props.disabled, "footer save is available")
  save.props.onClick()
  const sent = ui.configSets().filter(message => message.config?.coding_handoff)
  assert.equal(sent.length, 1)
  const panel = ui.renderPanel()
  const before = ui.messages.length
  ui.terminalInput(panel).props.onChange({ target: { checked: false } })
  assert.equal(ui.messages.slice(before).some(message => message?.type === "config.set"), false)
  assert.equal(ui.state().settingsSave.pending?.id, sent[0].id)
  assert.equal(ui.state().config.coding_handoff.open_local_terminal, false)
  assert.equal(textOf(ui.renderPanel()).includes("上一次设置还在等待确认"), true)
})

test("baseline: first ACP enable waits for acp.list and does not change local config", () => {
  const ui = harness()
  let view = ui.prepare()
  const disclosure = ui.rows(view).find((node: any) => node.type === "label" && textOf(node).includes(codingHandoffCopy.disclosureCheckbox))
  const disclosureInput = ui.rows(disclosure).find((node: any) => node.type === "input")
  assert.ok(disclosureInput, "disclosure checkbox")
  disclosureInput.props.onChange({ target: { checked: true } })
  view = ui.renderPanel()
  const start = ui.rows(view).find((node: any) => node.type === "button" && textOf(node).includes(codingHandoffCopy.ctaEnableAndStart))
  assert.ok(start, "enable and start")
  const before = ui.messages.length
  start.props.onClick()
  const sent = ui.messages.slice(before).filter(message => message?.type === "config.set")
  assert.equal(sent.length, 1)
  assert.equal(JSON.stringify(sent[0].config), JSON.stringify({ acp: { enabled: true } }))
  assert.equal(ui.state().acpEnabled, false)
  assert.equal(ui.state().config.acp?.enabled, undefined)
  const callback = ui.callbacks[ui.messages.lastIndexOf(sent[0])]
  assert.equal(typeof callback, "function")
  callback!({ ok: true })
  assert.equal(ui.messages.some(message => message?.type === "acp.ui_start"), false)
  assert.equal(ui.state().acpEnabled, false)
  assert.equal(textOf(ui.renderPanel()).includes("正在启用本机 Agent 会话"), true)
})

test("native profile starts via its public id while keeping the executable redacted", () => {
  const ui = harness()
  ui.prepare()
  const socket = ui.errorSocket()
  const profile = { id: "fixture", display_name: "Fixture", command: "", enabled: true, source: "config", profile: "review_readonly" }
  ui.props.acpAgents = [profile]
  const list = { type: "acp.list", agents: [profile], enabled: true }
  socket.send(list)
  assert.equal(ui.rows(ui.renderPanel()).some(n => n.type === "option" && n.props.value === "fixture"), false)
  socket.send({ ...list, native_review: true })
  assert.equal(ui.state().acpNative, true)
  workspaceReply(ui,"/repo")
  const panel = ui.renderPanel()
  assert.equal(ui.terminalInput(panel), undefined)
  assert.ok(ui.rows(panel).some(n => n.type === "option" && n.props.value === "fixture"))
  const disclosure = ui.checkbox(panel, codingHandoffCopy.disclosureCheckbox)
  ui.rows(disclosure).find(n => n.type === "input").props.onChange({ target: { checked: true } })
  const start = ui.rows(ui.renderPanel()).find(n => n.type === "button" && textOf(n) === codingHandoffCopy.ctaStartReview)
  assert.equal(start.props.disabled, false)
  start.props.onClick()
  const request = ui.messages.find(m => m.type === "acp.ui_start")
  assert.equal(request.agent_id, "fixture")
  assert.equal(request.command, undefined)
  assert.equal(request.workspace_root, "/repo")
  assert.equal(request.page_context, undefined)
  assert.equal(ui.configSets().length, 0)
  socket.send({ type:"acp.session.event", thread_id:"thread-a", session_id:"run", agent_id:"fixture", state:"offered",
    transport:"acp", progress_tail:"等待桌面批准",submission_id:request.submission_id })
  const offered=ui.renderPanel()
  assert.match(textOf(offered), /等待桌面批准/)
  const stop=ui.rows(offered).find(n => n.type === "button" && textOf(n).includes("停止"))
  assert.ok(stop)
  stop.props.onClick()
  const cancel=ui.messages.find(m => m.type === "acp.session.cancel")
  assert.equal(cancel.session_id, "run")
  assert.equal(cancel.thread_id, "thread-a")
  socket.send({ ...list, enabled: false, native_review: true })
  assert.equal(ui.state().acpEnabled, false)
  socket.send(list)
  assert.equal(ui.state().acpNative, false)
})
