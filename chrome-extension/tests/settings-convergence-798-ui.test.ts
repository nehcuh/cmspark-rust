/**
 * #798 UI convergence tests:
 * - PacksPanel NetSec settings link deep-links to tools-network
 * - SettingsSlideout tools-capabilities copy reflects #853 shell qualification
 * - NetSecSettingsSection: request-id ownership, unrelated error isolation, draft preservation on channel/backend failure/timeout/cancel, timeout unknown state, late/duplicate receipt rejection, and live region accessibility
 * - CodingHandoffSettingsSection: request-id ownership, unrelated error isolation, channel failure honesty, timeout unknown state, late receipt rejection, and live region accessibility
 * - localSettingsIntent covers tools-network, tools-desktop, privacy-autonomy, privacy-secrets, input-font, and #1038 translation aliases
 */
import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs"
import path from "node:path"
import vm from "node:vm"
import ts from "typescript"
import * as jsxRuntime from "react/jsx-runtime"
import { localSettingsIntent } from "../src/sidepanel/utils/settings-intent"

const root = process.cwd()

function flatten(node: any): any[] {
  if (!node || typeof node !== "object") return []
  if (Array.isArray(node)) return node.flatMap(flatten)
  return [node, ...flatten(node.props?.children)]
}

function textOf(node: any): string {
  if (typeof node === "string" || typeof node === "number") return String(node)
  if (Array.isArray(node)) return node.map(textOf).join("")
  if (node && typeof node === "object") return textOf(node.props?.children)
  return ""
}

test("PacksPanel deep-links NetSec shortcut to tools-network and SettingsSlideout reflects #853 shell qualification", () => {
  const packs = fs.readFileSync(path.join(root, "src/sidepanel/components/PacksPanel.tsx"), "utf8")
  assert.match(packs, /dispatch\(\{\s*type:\s*"OPEN_SETTINGS_SECTION",\s*section:\s*"tools-network"\s*\}\)/)

  const slideout = fs.readFileSync(path.join(root, "src/sidepanel/components/SettingsSlideout.tsx"), "utf8")
  assert.doesNotMatch(slideout, /工作区 \/ 扫描 \/ 命令等电源是否启用/)
  assert.match(slideout, /shell 随下方 enterprise 能力档提供，无单独电源/)
})

test("localSettingsIntent maps #798 / #1038 offline search aliases to exact destinations without side effects", () => {
  const cases: Array<[string, string]> = [
    ["网络扫描在哪", "tools-network"],
    ["netsec", "tools-network"],
    ["桌面操作", "tools-desktop"],
    ["运行自主度", "privacy-autonomy"],
    ["环境变量", "privacy-secrets"],
    ["对话字体", "input-font"],
    ["截图翻译超时", "model-translation"],
    ["保留版式", "model-translation"],
    ["打开内嵌终端", "tools-coding"],
  ]
  for (const [phrase, expectedDest] of cases) {
    const result = localSettingsIntent(phrase)
    if (!result || result.type !== "search") {
      assert.fail(`expected search for "${phrase}", got ${JSON.stringify(result)}`)
    }
    assert.equal(result.destination, expectedDest)
  }
})

test("NetSecSettingsSection isolates unrelated errors, preserves draft on failure/timeout/cancel, handles unknown & late/duplicate receipts, and uses live regions", () => {
  const source = fs.readFileSync(path.join(root, "src/sidepanel/components/NetSecSettingsSection.tsx"), "utf8")
  const states: any[] = []
  const refs: Array<{ current: any }> = []
  const effects: Array<{ deps?: any[]; cleanup?: () => void }> = []
  let stateCursor = 0
  let refCursor = 0
  let effectCursor = 0

  const listeners = new Set<(msg: any) => void>()
  const sent: Array<{ msg: any; cb?: (resp?: any) => void }> = []
  let nextLastError: { message: string } | undefined
  let nextResponse: { ok?: boolean; error?: string } | undefined = { ok: true }
  let confirmResult = true
  const dispatched: any[] = []
  const stableDispatch = (action: any) => dispatched.push(action)
  let timerSeq = 0
  const timers = new Map<number, () => void>()

  const chromeStub = {
    runtime: {
      get lastError() { return nextLastError },
      onMessage: {
        addListener: (fn: (msg: any) => void) => listeners.add(fn),
        removeListener: (fn: (msg: any) => void) => listeners.delete(fn),
      },
      sendMessage: (msg: any, cb?: (resp?: any) => void) => {
        sent.push({ msg, cb })
        if (cb) cb(nextResponse)
      },
    },
  }

  let listSeq = 0
  const exports: any = {}
  vm.runInNewContext(
    ts.transpileModule(source, {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
    }).outputText,
    {
      exports,
      chrome: chromeStub,
      window: { confirm: () => confirmResult },
      setTimeout: (fn: () => void) => {
        const id = ++timerSeq
        timers.set(id, fn)
        return id
      },
      clearTimeout: (id: number) => {
        timers.delete(id)
      },
      require(id: string) {
        if (id === "react") {
          return {
            useState(init: any) {
              const slot = stateCursor++
              if (!(slot in states)) states[slot] = typeof init === "function" ? init() : init
              return [
                states[slot],
                (val: any) => {
                  states[slot] = typeof val === "function" ? val(states[slot]) : val
                },
              ]
            },
            useRef(init: any) {
              const slot = refCursor++
              if (!refs[slot]) refs[slot] = { current: init }
              return refs[slot]
            },
            useEffect(fn: () => any, deps?: any[]) {
              const slot = effectCursor++
              const prev = effects[slot]
              if (!prev || !deps || !prev.deps || deps.some((v, i) => v !== prev.deps![i])) {
                prev?.cleanup?.()
                effects[slot] = { deps, cleanup: fn() }
              }
            },
          }
        }
        if (id === "react/jsx-runtime") return jsxRuntime
        if (id === "../store/agentStore") {
          return {
            useAgentStore: () => ({
              state: { activeThreadId: "thread-1", threads: [{ id: "thread-1" }] },
              dispatch: stableDispatch,
            }),
          }
        }
        if (id === "../ui/tokens") return { tokens: {} }
        if (id === "../utils/modules-list-epoch") {
          return {
            issueModulesListId: () => `modules-list-${++listSeq}`,
            modulesListGeneration: (msgId: unknown) => {
              const m = typeof msgId === "string" ? /^modules-list-(\d+)$/.exec(msgId) : null
              return m ? Number(m[1]) : null
            },
          }
        }
        throw new Error(`unexpected import ${id}`)
      },
    },
    { timeout: 2000 },
  )

  const render = () => {
    stateCursor = 0
    refCursor = 0
    effectCursor = 0
    return exports.NetSecSettingsSection()
  }
  const emit = (msg: any) => {
    for (const fn of [...listeners]) fn(msg)
  }
  const findInput = (tree: any) => flatten(tree).find(n => n.type === "input" && n.props.type === "text")
  const findAlert = (tree: any) => flatten(tree).find(n => n.props?.role === "alert")
  const findStatus = (tree: any) => flatten(tree).find(n => n.props?.role === "status")

  // Initial mount requests modules.list
  let tree = render()
  assert.equal(sent[0].msg.type, "modules.list")
  const initialListId = sent[0].msg.id

  // 1. Enable channel failure clears busy and reports error in role="alert" without fake progress text
  nextResponse = { ok: false, error: "桌面端未连接" }
  flatten(tree).find(n => n.type === "button" && textOf(n) === "开启").props.onClick()
  tree = render()
  assert.match(textOf(findAlert(tree)), /桌面端未连接/)
  assert.doesNotMatch(textOf(tree), /已发送开启请求/)
  assert.equal(flatten(tree).find(n => n.type === "button" && textOf(n) === "开启").props.disabled, false)

  // Hydrate enabled netsec module
  nextResponse = { ok: true }
  emit({
    type: "modules.list",
    id: initialListId,
    modules: { netsec: { available: true, enabled: true, target_allowlist: [] } },
  })
  tree = render()

  // 2. Confirm cancel preserves draft and sends zero writes
  confirmResult = false
  findInput(tree).props.onChange({ target: { value: "10.10.0.9" } })
  tree = render()
  sent.length = 0
  flatten(tree).find(n => n.type === "button" && textOf(n) === "添加").props.onClick()
  tree = render()
  assert.equal(sent.length, 0)
  assert.equal(findInput(tree).props.value, "10.10.0.9")

  // 3. Channel failure preserves draft, renders role="alert", and never chains auth
  confirmResult = true
  findInput(tree).props.onChange({ target: { value: "10.10.0.8" } })
  tree = render()
  nextLastError = { message: "disconnected channel" }
  nextResponse = undefined
  sent.length = 0
  flatten(tree).find(n => n.type === "button" && textOf(n) === "添加").props.onClick()
  tree = render()
  assert.equal(sent.length, 1)
  assert.equal(sent[0].msg.type, "modules.update")
  assert.ok(typeof sent[0].msg.id === "string" && sent[0].msg.id.startsWith("netsec-allowlist-"))
  assert.match(textOf(findAlert(tree)), /disconnected channel/)
  assert.equal(findInput(tree).props.value, "10.10.0.8")
  assert.equal(flatten(tree).find(n => n.type === "button" && textOf(n) === "添加").props.disabled, false)

  // 4. Unrelated voice error and foreign-id error MUST NOT clear pending auth or show in NetSec
  nextLastError = undefined
  nextResponse = { ok: true }
  findInput(tree).props.onChange({ target: { value: "10.10.0.5" } })
  tree = render()
  sent.length = 0
  flatten(tree).find(n => n.type === "button" && textOf(n) === "添加").props.onClick()
  assert.equal(sent.length, 1)
  const updateId = sent[0].msg.id

  emit({ type: "error", family: "voice", request_type: "voice.model.download", error: "unrelated voice failure" })
  emit({ type: "error", id: "foreign-op-999", error: "unrelated foreign error" })
  tree = render()
  assert.doesNotMatch(textOf(tree), /unrelated voice failure/)
  assert.doesNotMatch(textOf(tree), /unrelated foreign error/)
  assert.equal(flatten(tree).find(n => n.type === "button" && textOf(n) === "添加").props.disabled, true)

  // Now authoritative modules.updated arrives -> clears draft and chains netsec.authorize_task
  emit({
    type: "modules.updated",
    id: updateId,
    module: { target_allowlist: ["10.10.0.5"] },
    modules: { netsec: { enabled: true, target_allowlist: ["10.10.0.5"] } },
  })
  assert.equal(sent.length, 2)
  assert.equal(sent[1].msg.type, "netsec.authorize_task")
  assert.equal(sent[1].msg.user_gesture, true)
  assert.deepEqual(Array.from(sent[1].msg.targets), ["10.10.0.5"])
  const authId = sent[1].msg.id
  assert.ok(typeof authId === "string" && authId.startsWith("netsec-auth-"))
  tree = render()
  assert.equal(findInput(tree).props.value, "")

  // Duplicate modules.updated with retired id MUST NOT fire a second netsec.authorize_task
  emit({
    type: "modules.updated",
    id: updateId,
    module: { target_allowlist: ["10.10.0.5"] },
    modules: { netsec: { enabled: true, target_allowlist: ["10.10.0.5"] } },
  })
  assert.equal(sent.length, 2)

  // Authoritative netsec.authorized settles with role="status"
  emit({
    type: "netsec.authorized",
    id: authId,
    thread: { id: "thread-1", netsec_task_auth: { authorized: true, targets: ["10.10.0.5"] } },
  })
  tree = render()
  assert.match(textOf(findStatus(tree)), /本对话已授权 1 个扫描目标/)
  assert.equal(dispatched.some(a => a.type === "UPSERT_THREAD"), true)

  // 5. Owned backend error cancels pending auth, preserves draft, and prevents later modules.updated from chaining auth
  findInput(tree).props.onChange({ target: { value: "10.10.0.7" } })
  tree = render()
  sent.length = 0
  flatten(tree).find(n => n.type === "button" && textOf(n) === "添加").props.onClick()
  const rejectedUpdateId = sent[0].msg.id
  emit({ type: "error", id: rejectedUpdateId, error: "target rejected by companion" })
  tree = render()
  assert.match(textOf(findAlert(tree)), /target rejected by companion/)
  assert.equal(findInput(tree).props.value, "10.10.0.7")
  emit({
    type: "modules.updated",
    id: rejectedUpdateId,
    module: { target_allowlist: ["10.10.0.5", "10.10.0.7"] },
    modules: { netsec: { enabled: true, target_allowlist: ["10.10.0.5", "10.10.0.7"] } },
  })
  assert.equal(sent.some(s => s.msg.type === "netsec.authorize_task"), false)

  // 6. Timeout enters unknown state (role="alert"), preserves draft, releases busy, and ignores late modules.updated
  findInput(tree).props.onChange({ target: { value: "10.10.0.6" } })
  tree = render()
  sent.length = 0
  timers.clear()
  flatten(tree).find(n => n.type === "button" && textOf(n) === "添加").props.onClick()
  const timedOutId = sent[0].msg.id
  assert.equal(timers.size, 1)
  const fireTimeout = [...timers.values()][0]
  fireTimeout()
  tree = render()
  assert.match(textOf(findAlert(tree)), /结果未知/)
  assert.equal(findInput(tree).props.value, "10.10.0.6")
  assert.equal(flatten(tree).find(n => n.type === "button" && textOf(n) === "添加").props.disabled, false)

  // Late modules.updated after timeout MUST NOT trigger netsec.authorize_task
  emit({
    type: "modules.updated",
    id: timedOutId,
    module: { target_allowlist: ["10.10.0.5", "10.10.0.7", "10.10.0.6"] },
    modules: { netsec: { enabled: true, target_allowlist: ["10.10.0.5", "10.10.0.7", "10.10.0.6"] } },
  })
  assert.equal(sent.some(s => s.msg.type === "netsec.authorize_task"), false)
})

test("CodingHandoffSettingsSection isolates unrelated errors, handles timeout unknown & late receipts, and uses live regions", () => {
  const source = fs.readFileSync(path.join(root, "src/sidepanel/components/CodingHandoffSettingsSection.tsx"), "utf8")
  const states: any[] = []
  let stateCursor = 0
  const listeners = new Set<(msg: any) => void>()
  const sent: any[] = []
  let nextResponse: { ok?: boolean; error?: string } | undefined = { ok: true }
  let nextLastError: { message: string } | undefined
  let timerSeq = 0
  const timers = new Map<number, () => void>()

  const chromeStub = {
    runtime: {
      get lastError() { return nextLastError },
      onMessage: {
        addListener: (fn: (msg: any) => void) => listeners.add(fn),
        removeListener: (fn: (msg: any) => void) => listeners.delete(fn),
      },
      sendMessage: (msg: any, cb?: (resp?: any) => void) => {
        sent.push(msg)
        if (cb) cb(nextResponse)
      },
    },
  }

  const exports: any = {}
  vm.runInNewContext(
    ts.transpileModule(source, {
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX },
    }).outputText,
    {
      exports,
      chrome: chromeStub,
      setTimeout: (fn: () => void) => {
        const id = ++timerSeq
        timers.set(id, fn)
        return id
      },
      clearTimeout: (id: number) => {
        timers.delete(id)
      },
      require(id: string) {
        if (id === "react") {
          return {
            useState(init: any) {
              const slot = stateCursor++
              if (!(slot in states)) states[slot] = init
              return [
                states[slot],
                (val: any) => {
                  states[slot] = typeof val === "function" ? val(states[slot]) : val
                },
              ]
            },
          }
        }
        if (id === "react/jsx-runtime") return jsxRuntime
        if (id === "../ui/tokens") return { tokens: {} }
        if (id === "../ui/SectionHeader") return { SectionHeader: "SectionHeader" }
        if (id === "../coding-handoff/copy") {
          return {
            codingHandoffCopy: {
              settingsTitle: "编程助手",
              rediscover: "重新检测本机 CLI",
              adoptConfig: "写入 config",
            },
          }
        }
        throw new Error(`unexpected import ${id}`)
      },
    },
    { timeout: 2000 },
  )

  const render = (props: Record<string,unknown> = {}) => {
    stateCursor = 0
    return exports.CodingHandoffSettingsSection(props)
  }
  const emit = (msg: any) => {
    for (const fn of [...listeners]) fn(msg)
  }
  const findAlert = (tree: any) => flatten(tree).find(n => n.props?.role === "alert")
  const findStatus = (tree: any) => flatten(tree).find(n => n.props?.role === "status")

  // 1. Channel refused -> role="alert", no fake "已重新检测", listener cleaned up
  nextResponse = { ok: false, error: "Companion offline" }
  let tree = render()
  flatten(tree).find(n => n.type === "button" && textOf(n) === "重新检测本机 CLI").props.onClick()
  tree = render()
  assert.match(textOf(findAlert(tree)), /Companion offline/)
  assert.doesNotMatch(textOf(tree), /已重新检测/)
  assert.equal(listeners.size, 0)

  // 2. Unrelated voice error & foreign-id error are ignored; owned error settles with role="alert"
  nextResponse = { ok: true }
  sent.length = 0
  flatten(tree).find(n => n.type === "button" && textOf(n) === "写入 config").props.onClick()
  const adoptId1 = sent[0].id
  assert.ok(typeof adoptId1 === "string" && adoptId1.startsWith("acp-adopt-"))
  assert.equal(listeners.size, 1)
  emit({ type: "error", family: "voice", request_type: "voice.model.download", error: "unrelated voice error" })
  emit({ type: "error", id: "other-acp-id", error: "foreign acp error" })
  assert.equal(listeners.size, 1)
  emit({ type: "error", id: adoptId1, family: "acp", request_type: "acp.adopt_discovered", error: "acp config missing" })
  tree = render()
  assert.match(textOf(findAlert(tree)), /acp config missing/)
  assert.equal(listeners.size, 0)

  // 3. Timeout enters unknown state (role="alert") and cleans up listener so late acp.list is ignored
  sent.length = 0
  timers.clear()
  flatten(tree).find(n => n.type === "button" && textOf(n) === "写入 config").props.onClick()
  const timedOutId = sent[0].id
  assert.equal(timers.size, 1)
  ;[...timers.values()][0]()
  tree = render()
  assert.match(textOf(findAlert(tree)), /操作结果未知/)
  assert.equal(listeners.size, 0)
  emit({ type: "acp.list", id: timedOutId, enabled: true, agents: [], adopted: 3 })
  tree = render()
  assert.match(textOf(findAlert(tree)), /操作结果未知/)

  // 4. Recovery: adopt waits for real matching acp.list and shows role="status" count
  sent.length = 0
  flatten(tree).find(n => n.type === "button" && textOf(n) === "写入 config").props.onClick()
  const adoptId2 = sent[0].id
  assert.equal(listeners.size, 1)
  emit({ type: "acp.list", id: adoptId2, enabled: true, agents: [], adopted: 2 })
  tree = render()
  assert.match(textOf(findStatus(tree)), /已写入 2 项配置/)
  assert.equal(listeners.size, 0)

  const native = { nativeReview: true, acpEnabled: true, acpAgents: [
    { id:"review", display_name:"Review", command:"", enabled:true, source:"config" },
  ] }
  assert.match(textOf(render({...native,acpAgents:[]})), /设置 → ACP 智能体.*允许扩展查看名称.*保存连接/)
  sent.length = 0
  tree = render(native)
  assert.match(textOf(tree), /桌面已分享的编程助手/)
  assert.equal(flatten(tree).filter(n => n.type === "input").length, 1)
  flatten(tree).find(n => n.type === "input").props.onChange()
  assert.equal(sent[0].type, "acp.toggle_enabled")
  assert.equal(sent[0].enabled, false)
  assert.match(textOf(findStatus(render(native))), /待审批.*本次更改/)
  emit({ type:"acp.list", enabled:false, agents:[] })
  assert.equal(listeners.size, 1)
  emit({ type:"acp.list", id:sent[0].id, enabled:false, agents:native.acpAgents })
  assert.equal(listeners.size, 0)
  assert.match(textOf(findStatus(render(native))), /已更新编程接力设置/)
})
