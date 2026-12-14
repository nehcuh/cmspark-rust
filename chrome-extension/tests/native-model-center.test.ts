import test from "node:test"
import assert from "node:assert/strict"
import fs from "node:fs"
import vm from "node:vm"
import ts from "typescript"
import * as jsx from "react/jsx-runtime"
import * as center from "../src/sidepanel/utils/model-center"
import * as chat from "../src/sidepanel/utils/native-chat"
import * as reasoning from "../src/sidepanel/utils/reasoning-effort"
import { modelEndpointLabel } from "../src/sidepanel/utils/settings-navigation"

const local = { base_url: "http://127.0.0.1:8000/v1", model_name: "chat", has_key: false }
const legacy: center.ModelCenterView = {
  profiles: [{ ...local, id: "task", name: "审阅", model_name: "vision" }],
  chat_profile_id: null, main_model: { ...local, profile_name: null },
  meeting_minutes_profile_id: "task", meeting_visual_profile_id: null,
  translation: { mode: "profile", profile_id: "task", local: null, custom: null },
}
const native = { ...legacy, image_translation_profile_id: "task", screenshot_todo_profile_id: "task" }

test("native features require both task fields and a local service with an explicit port", () => {
  assert.equal(center.hasNativeTaskProfiles(legacy), false)
  assert.equal(center.hasNativeTaskProfiles({ ...legacy, screenshot_todo_profile_id: "task" }), false)
  assert.equal(center.hasNativeTaskProfiles({ ...legacy, image_translation_profile_id: null, screenshot_todo_profile_id: null }), true)
  assert.deepEqual(center.profileUses(legacy, "task"), ["会议纪要", "翻译"])
  assert.deepEqual(center.profileUses(native, "task"), ["会议纪要", "翻译", "截图翻译", "截图提取待办"])
  for (const url of ["http://[::1]:1/v1/", "http://127.0.0.1:65535", local.base_url]) assert.ok(center.isNativeModelEndpoint(url))
  for (const url of ["https://outside.example/v1", "http://127.0.0.1:1@outside.example", "http://127.0.0.1:1/v1?key=x", "http://[::1]:65536", "http://127.0.0.1:0", "http://localhost:80"]) {
    assert.equal(center.isNativeModelEndpoint(url), false)
  }
})

// Execute the actual component with the model-center snapshot already loaded.
// No DOM, extension connection, model request or saved credential is used.
function fixture(component: "ModelCenterControls" | "SettingsModelUses" | "TranslationModelControls", view: center.ModelCenterView, mode = "profiles", nativeChat?: chat.NativeChatState) {
  const snapshot = { model_center: view, config_revision: "current" }
  const state = { connectionState: "connected", configRevision: "current", config: local, nativeChat }
  const calls: any[] = []
  let loaded = false
  const modules: Record<string, any> = {
    "react/jsx-runtime": jsx,
    react: {
      useEffect() {}, useRef: (current: unknown) => ({ current }), useCallback: (fn: unknown) => fn,
      useState(value: unknown) {
        if (!loaded && value === null) { value = snapshot; loaded = true }
        if (component === "TranslationModelControls" && mode === "local" && value && typeof value === "object" && "inherit_target" in value) {
          value = { ...value, ...local, mode: "local", temperature_mode: "default", temperature_text: "0", reasoning_effort: "", reasoning_wire: "" }
        }
        if (value && typeof value === "object" && "api_key" in value) {
          value = { ...local, name: "fixture", protocol: "anthropic", api_key: "stale-secret" }
        }
        return [value, () => {}]
      },
    },
    "../store/agentStore": { useAgentStore: () => ({ state }) },
    "../ui/tokens": { tokens: {} },
    "../utils/native-chat": chat,
    "../utils/reasoning-effort": reasoning,
    "../utils/model-center": { ...center, requestModelCenter: async (_: unknown, save: unknown) => {
      if (save) calls.push(save)
      return snapshot
    } },
    "../utils/settings-navigation": { modelEndpointLabel },
    "./MeetingExternalAsrSettings": { useMeetingAsrState: () => ({}) },
    "./personal-workspace/useActivity": { useActivity: () => ({ snapshotCurrent: true, snapshot: { config: { extraction_mode: "ocr", ocr_ai_enabled: true } } }) },
    "./vision-reuse-logic": { resolveNativeVision: () => false },
    "./SettingsPage": { SettingsNavRow: "row" },
  }
  const source = fs.readFileSync("src/sidepanel/components/" + component + ".tsx", "utf8")
  const exports: any = {}
  vm.runInNewContext(ts.transpileModule(source, { compilerOptions: {
    module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX,
  } }).outputText, { exports, AbortController, require: (id: string) => modules[id] }, { timeout: 1000 })
  const nodes: any[] = []
  const visit = (v: any): string => {
    if (Array.isArray(v)) return v.map(visit).join("")
    if (!v?.props) return typeof v === "string" ? v : ""
    nodes.push(v)
    return visit(v.props.children)
  }
  const text = visit(exports[component]({ active: true, mode }))
  const row = (id: string) => nodes.find(n => n.props.destination === id).props
  return { nodes, text, row, calls }
}

test("native profile creation omits stale credentials and screenshot-only references prevent removal", async () => {
  const app = fixture("ModelCenterControls", { ...native, meeting_minutes_profile_id: null, translation: undefined })
  assert.match(app.text, /当前用于截图翻译/)
  assert.match(app.text, /当前用于截图提取待办/)
  assert.equal(app.nodes.find(n => n.props.children === "移除").props.disabled, true)
  assert.ok(!app.nodes.some(n => n.props.type === "password"))
  app.nodes.find(n => n.type === "form").props.onSubmit({ preventDefault() {} })
  await new Promise(resolve => setTimeout(resolve, 0))
  assert.equal(app.calls.length, 1)
  assert.deepEqual(JSON.parse(JSON.stringify(app.calls[0].action.provider)), {
    protocol: "openai", base_url: local.base_url, model_name: "chat",
  })
  assert.ok(fixture("ModelCenterControls", legacy).nodes.some(n => n.props.type === "password" && n.props.required))
  assert.match(fixture("ModelCenterControls", legacy, "visual").text, /关闭画面理解/)
  assert.match(fixture("ModelCenterControls", native, "visual").text, /跟随本机主模型，仍需逐次授权/)
})

test("uses show the named native OCR, minutes and translation receivers, without masking broken bindings", () => {
  const { row } = fixture("SettingsModelUses", native)
  assert.match(row("model-chat").current, /chat/)
  for (const id of ["model-activity", "model-meeting-minutes", "model-translation"]) assert.match(row(id).current, /vision/)
  assert.match(row("model-meeting-visual").current, /跟随本机主模型/)
  assert.match(row("model-translation").description, /截图翻译.*vision/)
  const missing = fixture("SettingsModelUses", { ...native, screenshot_todo_profile_id: "removed" })
  assert.match(missing.row("model-activity").current, /未就绪/)
  const old = fixture("SettingsModelUses", legacy).row
  assert.equal(old("model-meeting-visual").current, "已关闭")
  assert.equal(old("model-meeting-minutes").current, "独立纪要模型未就绪")
  assert.equal(old("model-translation").current, "所选翻译配置未就绪")
})

test("remote chat only affects inherited tasks and cannot substitute for a required local model", () => {
  const remote: chat.NativeChatState = { protocol: "gemini", model_name: "flash", ready: true, authorized: false }
  const { row } = fixture("SettingsModelUses", native, "profiles", remote)
  assert.equal(row("model-chat").current, "flash · Google Gemini · 待授权")
  assert.match(row("model-meeting-minutes").current, /vision/)
  assert.doesNotMatch(row("model-meeting-minutes").current, /flash|Gemini/)
  assert.match(row("model-activity").current, /vision/)
  const unbound = fixture("SettingsModelUses", {
    ...native, meeting_minutes_profile_id: null, screenshot_todo_profile_id: null, translation: undefined,
  }, "profiles", remote).row
  assert.match(unbound("model-meeting-minutes").current, /flash · Google Gemini/)
  assert.match(unbound("model-translation").current, /flash · Google Gemini/)
  assert.match(unbound("model-activity").current, /需选择本机模型/)
  assert.match(unbound("model-background").current, /需切换到本机模型/)
})

test("native translation shows the real receiver and only offers accepted dedicated bindings", () => {
  const remote: chat.NativeChatState = { protocol: "responses", model_name: "gpt-demo", ready: true, authorized: true }
  const app = fixture("TranslationModelControls", native, "local", remote)
  assert.match(app.text, /当前 审阅/)
  assert.match(app.text, /读取本机模型/)
  assert.match(app.text, /保存翻译模型/)
  assert.doesNotMatch(app.text, /远程模型|自定义温度|截图翻译超时/)
  const inherited = fixture("TranslationModelControls", { ...native, translation: undefined }, "inherit", remote)
  assert.match(inherited.text, /gpt-demo · OpenAI Responses/)
  const old = fixture("TranslationModelControls", legacy, "local")
  assert.match(old.text, /远程模型/)
  assert.match(old.text, /截图翻译超时/)
})
