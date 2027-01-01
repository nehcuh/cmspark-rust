/**
 * Phase 2b: shell gate navigation and module-power waiting.
 * Calls the real navigation handler and the real PacksPanel enable path.
 */
import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs"
import path from "node:path"
import vm from "node:vm"
import ts from "typescript"
import { humanizeSidepanelGateError } from "../src/sidepanel/utils/gate-error-copy"
import { extractShellCardData } from "../src/sidepanel/utils/shell-card-utils"

const FORBIDDEN = ["modules.set_enabled", "modules.set_profile", "config.set", "pack.apply"]

function textOf(node: any): string {
  if (node == null || typeof node === "boolean") return ""
  if (typeof node === "string" || typeof node === "number") return String(node)
  if (Array.isArray(node)) return node.map(textOf).join("")
  if (typeof node === "object") return textOf(node.props?.children)
  return ""
}

test("shell and enterprise gate errors keep the existing copy and add navigation", async () => {
  const { gateErrorChatMessage } = await import("../src/sidepanel/utils/shell-enable-navigation")
  const shell = gateErrorChatMessage("module_disabled:shell — enable in settings (modules.set_enabled) before use", "thread-a", "id-shell")
  const profile = gateErrorChatMessage("enterprise_profile_required — set capability_profile=enterprise for shell/netsec", "thread-a", "id-profile")
  assert.equal(shell.content, humanizeSidepanelGateError("module_disabled:shell — enable in settings (modules.set_enabled) before use"))
  assert.match(shell.content, /本机能力/)
  assert.match(shell.content, /能力档/)
  assert.deepEqual(shell.shellEnableNavigation, { packs: true, settingsSection: "integrations" })
  assert.deepEqual(profile.shellEnableNavigation, { packs: true, settingsSection: "integrations" })
  for (const raw of [
    "module_disabled:netsec — enable in settings (modules.set_enabled) before use",
    "本机能力未开启",
    "tool_not_allowed",
    "NETSEC_SCOPE",
  ]) {
    const message = gateErrorChatMessage(raw, "thread-a", "id-other")
    assert.equal(message.shellEnableNavigation, undefined, raw)
    assert.equal(message.content, humanizeSidepanelGateError(raw))
  }
})

test("navigation buttons open packs and the capability page without sending permission messages", async () => {
  const sent: any[] = []
  const opened: string[] = []
  const actions: any[] = []
  const ui = renderActions(() => import("../src/sidepanel/components/ShellEnableActions"), {
    send(message: any) { sent.push(message) },
    openPacks(id: string) { opened.push(id); return Promise.resolve(true) },
    dispatch(action: any) { actions.push(action) },
  })
  const buttons = ui.rows(ui.render()).filter((node: any) => node.type === "button")
  assert.equal(buttons.length, 2)
  buttons[0].props.onClick()
  buttons[1].props.onClick()
  assert.deepEqual(opened, ["packs"])
  assert.equal(JSON.stringify(actions), JSON.stringify([{ type: "OPEN_SETTINGS_SECTION", section: "integrations" }]))
  assert.deepEqual(sent.filter(message => FORBIDDEN.includes(message?.type)), [])
})

test("the first shell_exec module failure renders navigation on the tool card", async () => {
  const result = {
    success: false,
    error: "module_disabled:shell — enable in settings (modules.set_enabled) before use",
    data: { error_code: "SHELL_SCOPE_DENIED" },
  }
  const card = extractShellCardData({ command: "pwd" }, result)
  assert.match(card.stderr, /module_disabled:shell/)
  assert.match(card.body, /\[stderr\][\s\S]*module_disabled:shell/)
  const unrelated = extractShellCardData({ command: "pwd" }, { success: false, error: "command not found", data: { stderr: "command not found", exit_code: 127 } })
  const sent: any[] = []
  const opened: string[] = []
  const actions: any[] = []
  const ports = { send(message: any) { sent.push(message) }, openPacks(id: string) { opened.push(id); return Promise.resolve(true) }, dispatch(action: any) { actions.push(action) } }
  const shown = renderNavigation(null, { text: card.stderr }, ports)
  assert.equal(shown.rows(shown.render()).filter((node: any) => node.type === "button").length, 2)
  shown.rows(shown.render()).filter((node: any) => node.type === "button").forEach((node: any) => node.props.onClick())
  const hidden = renderNavigation(null, { text: unrelated.stderr }, ports)
  assert.equal(hidden.rows(hidden.render()).filter((node: any) => node.type === "button").length, 0)
  assert.deepEqual(opened, ["packs"])
  assert.equal(JSON.stringify(actions), JSON.stringify([{ type: "OPEN_SETTINGS_SECTION", section: "integrations" }]))
  assert.deepEqual(sent.filter(message => FORBIDDEN.includes(message?.type)), [])
})

test("a formatted enterprise gate chat.error still exposes navigation after the machine code is removed", async () => {
  const { gateErrorChatMessage } = await import("../src/sidepanel/utils/shell-enable-navigation")
  const formatted = humanizeSidepanelGateError("enterprise_profile_required — set capability_profile=enterprise for shell/netsec")
  assert.equal(formatted.includes("enterprise_profile_required"), false)
  assert.match(formatted, /本机能力未开启或当前安装通道不足/)
  const message = gateErrorChatMessage(formatted, "thread-a", "id-formatted")
  assert.deepEqual(message.shellEnableNavigation, { packs: true, settingsSection: "integrations" })
  assert.match(message.content, /本机能力/)
  const other = gateErrorChatMessage(humanizeSidepanelGateError("NETSEC_SCOPE target denied"), "thread-a", "id-other")
  assert.equal(other.shellEnableNavigation, undefined)
})

function latestList(ui: { messages: Array<{ type?: string; id?: unknown }> }) {
  const request = [...ui.messages].reverse().find(message => message?.type === "modules.list")
  assert.equal(typeof request?.id, "string")
  return { id: request!.id }
}

test("shell scene row follows provision and netsec keeps its power button", () => {
  // Enterprise no longer has a shell power switch, so this row cannot send modules.set_enabled for shell.
  const ui = packsPanel()
  ui.deliver({ ...latestList(ui), type: "modules.list", shell_provision: "community", modules: { shell: { available: true, enabled: false }, netsec: { available: true, enabled: false } } })
  const view = ui.render()
  const shown = ui.rows(view).map((node: any) => textOf(node)).join("")
  assert.match(shown, /确认升档后可用/)
  assert.equal(textOf(view).includes("未开启：本机命令"), false)
  const beforeProfile = ui.messages.length
  ui.button("前往能力档确认升档").props.onClick()
  assert.deepEqual(ui.messages.slice(beforeProfile).filter(message => FORBIDDEN.includes(message?.type)), [])
  ui.buttonIn(view, "网络扫描", "开启").props.onClick()
  assert.equal(JSON.stringify(ui.messages.filter(message => message.type === "modules.set_enabled").at(-1)), JSON.stringify({ type: "modules.set_enabled", module: "netsec", enabled: true }))
  ui.deliver({ type: "error", error: "SHELL_PROVISION_RESULT_UNKNOWN" })
  const unknown = ui.render()
  assert.match(ui.rows(unknown).map((node: any) => textOf(node)).join(""), /提供状态未知/)
  const beforeRefresh = ui.messages.length
  ui.button("刷新本机能力列表").props.onClick()
  const refreshMessages = ui.messages.slice(beforeRefresh)
  assert.deepEqual(refreshMessages.map(message => message.type), ["modules.list"])
  assert.deepEqual(refreshMessages.filter(message => FORBIDDEN.includes(message.type)), [])
  ui.deliver({ ...latestList(ui), type: "modules.list", shell_provision: "provided", modules: { shell: { available: true, enabled: true }, netsec: { available: true, enabled: true } } })
  const providedView = ui.render()
  const provided = ui.rows(providedView).map((node: any) => textOf(node)).join("")
  assert.match(provided, /已由 enterprise 档提供/)
  assert.match(provided, /✓ 网络扫描/)
  assert.equal(provided.includes("未开启：本机命令"), false)
})

function loadNavigationModule() {
  const output: any = {}
  const source = fs.readFileSync(path.resolve(process.cwd(), "src/sidepanel/utils/shell-enable-navigation.ts"), "utf8")
  vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } }).outputText, {
    exports: output,
    require: (id: string) => {
      if (id === "../types") return {}
      if (id === "./gate-error-copy") return { humanizeSidepanelGateError }
      throw new Error(id)
    },
  }, { timeout: 5000, filename: "shell-enable-navigation.ts" })
  return output
}

function renderNavigation(Component: any, props: any, ports: { send: (message: any) => void; openPacks: (id: string) => Promise<boolean>; dispatch: (action: any) => void }) {
  return renderComponent(Component, props, ports)
}

function renderActions(load: () => Promise<any>, ports: { send: (message: any) => void; openPacks: (id: string) => Promise<boolean>; dispatch: (action: any) => void }) {
  return renderComponent(loadNavigationComponent(), { navigation: { packs: true, settingsSection: "integrations" } }, ports, load)
}

function loadNavigationComponent() {
  return renderComponentModule().ShellEnableActions
}

function renderComponentModule() {
  const output: any = {}
  const source = fs.readFileSync(path.resolve(process.cwd(), "src/sidepanel/components/ShellEnableActions.tsx"), "utf8")
  vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX } }).outputText, {
    exports: output,
    require: (id: string) => {
      if (id === "react") return { useState: (v: any) => [v, () => {}], useRef: (v: any) => ({ current: v }), useEffect() {} }
      if (id === "react/jsx-runtime") return { jsx: (type: any, props: any) => ({ type, props }), jsxs: (type: any, props: any) => ({ type, props }), Fragment: "fragment" }
      if (id === "../store/agentStore") return { useAgentStore: () => ({ dispatch() {} }) }
      if (id === "./ContextPanelHost") return { useContextPanelHostOptional: () => null }
      if (id === "../utils/shell-enable-navigation") return loadNavigationModule()
      throw new Error(id)
    },
  }, { timeout: 5000, filename: "ShellEnableActions.tsx" })
  return output
}

function renderComponent(Component: any, props: any, ports: { send: (message: any) => void; openPacks: (id: string) => Promise<boolean>; dispatch: (action: any) => void }, load?: () => Promise<any>) {
  const slots = new Map<string, { cells: any[]; effects: any[] }>()
  let frame: { cells: any[]; effects: any[] } | undefined
  let cursor = 0
  let effectCursor = 0
  const effectQueue: Array<() => void> = []
  const flush = () => { while (effectQueue.length) effectQueue.shift()!() }
  const react: any = {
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
    useEffect: (effect: () => any, deps: any[]) => {
      const owned = frame!, index = effectCursor++, old = owned.effects[index]
      if (!old || deps.length !== old.deps.length || deps.some((value: any, i: number) => value !== old.deps[i])) {
        const next = { deps, cleanup: undefined as any }
        owned.effects[index] = next
        effectQueue.push(() => { old?.cleanup?.(); next.cleanup = effect() })
      }
    },
  }
  const root = path.resolve(process.cwd(), "src/sidepanel")
  const source = fs.readFileSync(path.join(root, "components/ShellEnableActions.tsx"), "utf8")
  const output: any = {}
  vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX } }).outputText, {
    exports: output,
    require: (id: string) => {
      if (id === "react") return react
      if (id === "react/jsx-runtime") return { jsx: (type: any, props: any) => ({ type, props }), jsxs: (type: any, props: any) => ({ type, props }), Fragment: "fragment" }
      if (id === "../store/agentStore") return { useAgentStore: () => ({ dispatch: ports.dispatch }) }
      if (id === "./ContextPanelHost") return { useContextPanelHostOptional: () => ({ openPanelForce: ports.openPacks }) }
      if (id === "../utils/shell-enable-navigation") return loadNavigationModule()
      throw new Error(`unexpected ${id}`)
    },
    chrome: { runtime: { sendMessage: ports.send } },
  }, { timeout: 5000, filename: "ShellEnableActions.tsx" })
  void load
  const rows = (node: any, depth = 0): any[] => {
    if (!node || typeof node !== "object" || depth > 6) return []
    if (Array.isArray(node)) return node.flatMap(child => rows(child, depth))
    const rendered = typeof node.type === "function" ? rows(node.type(node.props), depth + 1) : []
    return [node, ...rows(node.props?.children, depth), ...rendered]
  }
  return { rows, render() { if (!slots.has("actions")) slots.set("actions", { cells: [], effects: [] }); frame = slots.get("actions"); cursor = 0; effectCursor = 0; const ui = (props.text !== undefined ? output.ShellFailureNavigation : output.ShellEnableActions)(props); frame = undefined; flush(); return ui } }
}

function packsPanel(nativeTemplates = false, craft = false, task?: {fleet_after_run_id: string; mission_pack_id?: string}) {
  const messages: any[] = []
  const callbacks: Array<((response?: any) => void) | undefined> = []
  let lastError: { message: string } | undefined
  const listeners: Array<(message: any) => void> = []
  const slots = new Map<string, { cells: any[]; effects: any[] }>()
  let frame: { cells: any[]; effects: any[] } | undefined
  let cursor = 0
  let effectCursor = 0
  const effectQueue: Array<() => void> = []
  const flush = () => { while (effectQueue.length) effectQueue.shift()!() }
  const react: any = {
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
    useCallback: (fn: any, deps: any[]) => {
      const owned = frame!, index = cursor++, old = owned.cells[index]
      if (!old || !deps || deps.some((v, i) => v !== old.deps[i])) owned.cells[index] = {fn, deps}
      return owned.cells[index].fn
    },
    useEffect: (effect: () => any, deps: any[] = []) => {
      const owned = frame!, index = effectCursor++, old = owned.effects[index]
      if (!old || deps.length !== old.deps.length || deps.some((value: any, i: number) => value !== old.deps[i])) {
        const next = { deps, cleanup: undefined as any }
        owned.effects[index] = next
        effectQueue.push(() => { old?.cleanup?.(); next.cleanup = effect() })
      }
    },
  }
  const root = path.resolve(process.cwd(), "src/sidepanel")
  const modules = new Map<string, any>()
  function load(file: string): any {
    const filename = path.resolve(file)
    if (modules.has(filename)) return modules.get(filename)
    const output: any = {}
    modules.set(filename, output)
    const code = ts.transpileModule(fs.readFileSync(filename, "utf8"), { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS, jsx: ts.JsxEmit.ReactJSX } }).outputText
    vm.runInNewContext(code, {
      exports: output,
      require: (id: string) => {
        if (id === "react") return react
        if (id === "react/jsx-runtime") return { jsx: (type: any, props: any) => ({ type, props }), jsxs: (type: any, props: any) => ({ type, props }), Fragment: "fragment" }
        if (id === "../store/agentStore") return { useAgentStore: () => ({ state: { activeThreadId: "thread-a",
          threads: task ? [{ id: "thread-a", ...task }] : [], messages:[{id:"sample"}], knowledgeDocs: [],
          ...(nativeTemplates ? { config: { native_approval_policy:"manual" } } : {}) }, dispatch: stableDispatch }) }
        if (id === "./ui/Modal") return { Modal:"dialog" }
        if (id === "./ContextPanelHost") return { useContextPanelHostOptional: () => null }
        if (id === "./ShellEnableActions") return load(path.join(root, "components/ShellEnableActions.tsx"))
        if (id === "./NativeWorkspaceSwitch") return nativeTemplates ? { NativeWorkspaceSwitch: () => null } : load(path.join(root, "components/NativeWorkspaceSwitch.tsx"))
        if (id === "./ShellProvisionRow") return load(path.join(root, "components/ShellProvisionRow.tsx"))
        if (id === "../utils/shell-enable-navigation" || id === "./gate-error-copy") return id.endsWith("gate-error-copy") ? { humanizeSidepanelGateError } : loadNavigationModule()
        if (id === "../types") return {}
        if (id === "../ui/tokens") return load(path.join(root, "ui/tokens.ts"))
        if (id === "../packs-panel-logic") return load(path.join(root, "packs-panel-logic.ts"))
        if (id === "../utils/modules-list-epoch") return load(path.join(root, "utils/modules-list-epoch.ts"))
        throw new Error(`unexpected ${id}`)
      },
      crypto: { randomUUID: () => "expert-request" },
      chrome: { runtime: {
        get lastError() { return lastError },
        sendMessage: (message: any, callback?: (response?: any) => void) => { messages.push(message); callbacks.push(callback); return Promise.resolve() },
        onMessage: { addListener(fn: any) { listeners.push(fn) }, removeListener() {} },
      } },
      window: { confirm: () => false, setTimeout: () => 1, clearTimeout() {} },
      setTimeout: () => 1,
      clearTimeout() {},
      console,
    }, { timeout: 5000, filename })
    return output
  }
  const stableDispatch = () => {}
  const panel = load(path.join(root, craft ? "components/SkillCraftPanel.tsx" : "components/PacksPanel.tsx"))
  const rows = (node: any, depth = 0): any[] => {
    if (!node || typeof node !== "object" || depth > 6) return []
    if (Array.isArray(node)) return node.flatMap(child => rows(child, depth))
    const rendered = typeof node.type === "function" ? rows(node.type(node.props), depth + 1) : []
    return [node, ...rows(node.props?.children, depth), ...rendered]
  }
  const api = {
    messages,
    rows,
    render() {
      if (!slots.has("packs")) slots.set("packs", { cells: [], effects: [] })
      frame = slots.get("packs"); cursor = 0; effectCursor = 0
      const ui = craft ? panel.SkillCraftPanel({onClose:stableDispatch}) : panel.PacksPanel()
      frame = undefined
      flush()
      return ui
    },
    deliver(message: any) { for (const listener of listeners) listener(message) },
    replyLast(response?: any, error?: { message: string }) {
      const callback = callbacks.at(-1)
      assert.equal(typeof callback, "function")
      lastError = error
      try { callback!(response) } finally { lastError = undefined }
    },
    button(label: string) {
      const found = rows(api.render()).filter((node: any) => node.type === "button" && textOf(node) === label)
      assert.equal(found.length, 1, label)
      return found[0]
    },
    buttonIn(view: any, rowText: string, label: string) {
      const hosts = rows(view).filter((node: any) => textOf(node).includes(rowText) && rows(node).some((child: any) => child.type === "button" && textOf(child) === label))
      const host = hosts.sort((left: any, right: any) => textOf(left).length - textOf(right).length)[0]
      assert.ok(host, `${rowText} ${label}`)
      return rows(host).find((node: any) => node.type === "button" && textOf(node) === label)
    },
  }
  api.render()
  return api
}

test("template attach, detach and save-and-attach carry the reviewed task boundary", () => {
  const task = { fleet_after_run_id: "previous" }
  const item = { id: "review-test", name: "Review", version: "0.1.0", kind: "mission", origin: "installed",
    pack_revision: "d".repeat(64), editable: false }
  const attach = packsPanel(true, false, task)
  attach.deliver({ type: "pack.list", packs: [item] })
  attach.button("用于本对话").props.onClick()
  const dialog = attach.rows(attach.render()).find((node: any) => node.props?.["aria-label"] === "确认用于本对话")
  attach.rows(dialog).find((node: any) => node.type === "button" && textOf(node) === "用于本对话").props.onClick()
  const detach = packsPanel(true, false, { ...task, mission_pack_id: item.id })
  detach.button("退出模板").props.onClick()
  const copy = packsPanel(true, false, task)
  copy.deliver({ type: "pack.list", packs: [item] })
  copy.button("另存为我的").props.onClick()
  copy.deliver({ type: "pack.get", id: copy.messages.at(-1).id, pack: { ...item, installation: "fixture",
    system_prompt_append: "Review details", tools: { mode: "allowlist", allow: [], deny: [] } } })
  copy.button("保存并用于本对话").props.onClick()
  for (const [panel, type] of [[attach, "pack.apply"], [detach, "pack.unapply"], [copy, "pack.save_user"]] as const) {
    const request = panel.messages.at(-1)
    assert.equal(request.type, type)
    assert.equal(request.thread_id ?? request.apply_thread_id, "thread-a")
    assert.equal(request.fleet_after_run_id, task.fleet_after_run_id)
  }
})

test("#1095 native template picker supplies no path, honors the receipt and clones with no tools", () => {
  const panel=packsPanel(true)
  panel.button("选择模板文件夹").props.onClick()
  const install=panel.messages.at(-1)
  assert.equal(install.type,"pack.install")
  assert.equal(install.selection,"folder")
  assert.equal(install.user_gesture,true)
  assert.equal("dir" in install || "zip_path" in install,false)
  const item={id:"review-test",name:"Review",version:"0.1.0",kind:"mission",origin:"installed",pack_revision:"d".repeat(64),editable:false}
  panel.deliver({type:"pack.installed",id:"foreign",kind:"mission",pack_id:item.id,packs:[item]})
  assert.equal(panel.button("卸载本机副本").props.disabled,true)
  panel.deliver({type:"pack.installed",id:install.id,kind:"mission",pack_id:item.id,packs:[item]})
  assert.equal(panel.button("卸载本机副本").props.disabled,false)
  panel.button("另存为我的").props.onClick()
  const get=panel.messages.at(-1)
  assert.equal(get.type,"pack.get")
  panel.deliver({type:"pack.get",id:get.id,pack:{...item,installation:"fixture",system_prompt_append:"Review details",
    tools:{mode:"allowlist",allow:[],deny:[]}}})
  panel.button("保存").props.onClick()
  const save=panel.messages.at(-1)
  assert.equal(save.type,"pack.save_user")
  assert.equal(save.copy_source.pack_revision,item.pack_revision)
  assert.equal(save.copy_source.scope_confirmed,false)
  assert.equal(save.tools.mode,"allowlist")
  assert.equal(save.tools.allow.length,0)
  panel.deliver({type:"pack.saved_user",id:"user-copy",request_id:save.request_id,pack_id:"user-copy",packs:[item]})
  panel.button("卸载本机副本").props.onClick()
  const remove=panel.messages.at(-1)
  assert.equal(remove.type,"pack.uninstall")
  assert.equal(remove.pack_id,item.id)
  assert.equal(remove.pack_revision,item.pack_revision)
})
test("#1095 history review pages retain the full selection and can cancel the exact request", () => {
  const panel=packsPanel(true)
  panel.button("专家 · 0").props.onClick()
  panel.button("从全部历史归纳专家").props.onClick()
  const first=panel.messages.at(-1)
  assert.equal(first.type,"pack.distill_all_scan")
  assert.equal(first.count_only,true)
  const receipt={id:first.id,type:"pack.distill_all_count",count_id:"first",eligible:230,selected:230,with_digest:120,items:[{index:0,title:"checklist"}],omit:[],page:0,pages:16,estimated_calls:14,output_tokens:28672}
  panel.deliver(receipt)
  panel.button("下一页").props.onClick()
  assert.equal(panel.messages.at(-1).page,1)
  panel.deliver({...receipt,count_id:"next",page:1,items:[{index:15,title:"new"}]})
  panel.button("清空选择").props.onClick()
  const omitted=panel.messages.at(-1).omit
  assert.equal(omitted.length,230)
  panel.deliver({...receipt,count_id:"empty",page:1,omit:omitted,selected:0})
  assert.equal(panel.button("开始归纳").props.disabled,true)
  panel.button("全选所有页").props.onClick()
  assert.equal(panel.messages.at(-1).omit.length,0)
  panel.deliver({...receipt,count_id:"full",page:1,duplicate:true})
  panel.button("确认再次归纳").props.onClick()
  const work=panel.messages.at(-1)
  assert.equal(work.count_id,"full")
  assert.equal(work.repeat,true)
  assert.equal(work.type,"pack.distill_all_scan")
  panel.button("停止归纳").props.onClick()
  assert.equal(panel.messages.at(-1).type,"pack.distill_cancel")
  assert.equal(panel.messages.at(-1).target_id,work.id)
})

test("#1095 whole-thread skill counts before sending excerpts and rejects late results after cancellation", () => {
  const panel=packsPanel(true,true)
  panel.rows(panel.render()).find(x=>x.type==="input" && x.props.type==="radio").props.onChange()
  panel.button("核对范围").props.onClick()
  const first=panel.messages.at(-1)
  assert.equal(first.type,"skill.craft")
  assert.equal(first.count_only,true)
  assert.equal(first.message_count,0)
  panel.deliver({type:"skill.craft_count",thread_id:"thread-a",id:first.id,count_id:"review",excerpts:130,estimated_calls:10,output_tokens:20480,duplicate:false})
  panel.button("确认分析").props.onClick()
  const work=panel.messages.at(-1)
  assert.equal(work.count_id,"review")
  assert.equal(work.message_count,0)
  assert.equal(work.count_only,undefined)
  panel.button("停止分析").props.onClick()
  assert.equal(panel.messages.at(-1).type,"pack.distill_cancel")
  assert.equal(panel.messages.at(-1).target_id,work.id)
  panel.deliver({type:"skill.crafted",id:work.id,thread_id:"thread-a",skill:{name:"late"}})
  assert.equal(panel.button("核对范围").props.disabled,false)
})
