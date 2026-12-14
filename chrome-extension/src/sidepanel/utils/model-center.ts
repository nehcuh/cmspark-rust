import type { LocalReasoningWireKind, ModelCapabilityInfo, ReasoningEffort } from "./reasoning-effort"

export type StoredReasoningWireKind = Exclude<LocalReasoningWireKind, "none">
export type TranslationInheritTarget = "chat" | "meeting_minutes"
export type TranslationLayoutReceiver = "vision" | "local"
export type { ModelCapabilityInfo }

export type EffectiveTranslationWireParams = {
  temperature: number | null
  temperature_capped_from?: number
  reasoning_effort: ReasoningEffort | null
  reasoning_source: "auxiliary" | "omitted_unsupported" | "omitted_unknown"
  auxiliary_setting: "none" | "low"
}

export type ModelProfile = { id: string; name: string; model_name: string; base_url: string; has_key: boolean }
export type TranslationModelView = {
  mode: "inherit" | "profile" | "local" | "custom"
  inherit_target?: TranslationInheritTarget
  legacy_inherit_minutes?: boolean
  profile_id: string | null
  local: {
    base_url: string
    model_name: string
    temperature?: number | null
    reasoning_effort?: ReasoningEffort | null
    reasoning_wire?: StoredReasoningWireKind | null
  } | null
  custom: {
    model_name: string
    base_url: string
    protocol: "openai" | "anthropic"
    has_key: boolean
    temperature?: number | null
    reasoning_effort?: ReasoningEffort | null
  } | null
  layout_receiver?: TranslationLayoutReceiver
  layout_timeout_ms?: number | null
  effective_layout_timeout_ms?: number
  inherited_vision_timeout_ms?: number
  main_translation_params?: EffectiveTranslationWireParams | null
  profile_translation_params?: Record<string, EffectiveTranslationWireParams>
}
export type ModelCenterView = {
  profiles: ModelProfile[]
  chat_profile_id: string | null
  meeting_visual_profile_id?: string | null
  image_translation_profile_id?: string | null
  screenshot_todo_profile_id?: string | null
  configured_vision?: { model_name: string; base_url: string } | null
  main_model?: { model_name: string; base_url: string; has_key: boolean; profile_name: string | null } | null
  meeting_minutes_profile_id: string | null
  translation?: TranslationModelView
}

// The desktop supplies both fields even before either task has a binding.
// Older model centers and views still loading must retain the legacy form.
export function hasNativeTaskProfiles(view: ModelCenterView | undefined | null): boolean {
  return !!view && (["image_translation_profile_id", "screenshot_todo_profile_id"] as const).every(key =>
    Object.hasOwn(view, key) && (view[key] === null || typeof view[key] === "string" && view[key].length > 0))
}

export function isNativeModelEndpoint(base: string): boolean {
  const port = /^http:\/\/(?:127\.0\.0\.1|\[::1\]):([0-9]+)(?:\/(?:v1\/?)?)?$/.exec(base)?.[1]
  return !!port && Number(port) > 0 && Number(port) <= 65535
}

export function profileUses(view: ModelCenterView, id: string): string[] {
  const uses: string[] = []
  if (view.chat_profile_id === id) uses.push("对话")
  if (view.meeting_minutes_profile_id === id) uses.push("会议纪要")
  if (view.meeting_visual_profile_id === id) uses.push("会议画面")
  if (view.translation?.mode === "profile" && view.translation.profile_id === id) uses.push("翻译")
  if (hasNativeTaskProfiles(view)) {
    if (view.image_translation_profile_id === id) uses.push("截图翻译")
    if (view.screenshot_todo_profile_id === id) uses.push("截图提取待办")
  }
  return uses
}

export type ModelCenterState = {
  type: "model.center.state"
  id: string
  config_revision: string
  model_center: ModelCenterView
}
type TranslationCommonAction = {
  layout_receiver?: TranslationLayoutReceiver
  layout_timeout_ms?: number | null
}
export type ModelCenterAction =
  | { kind: "save_current"; name: string }
  | { kind: "create"; name: string; provider: { protocol: "openai" | "anthropic"; base_url: string; model_name: string; api_key?: string } }
  | { kind: "rename"; profile_id: string; name: string }
  | { kind: "remove"; profile_id: string }
  | { kind: "bind"; scope: "chat" | "meeting_minutes" | "meeting_visual"; profile_id: string | null }
  | ({ kind: "set_translation"; mode: "inherit"; inherit_target?: TranslationInheritTarget } & TranslationCommonAction)
  | ({ kind: "set_translation"; mode: "profile"; profile_id: string } & TranslationCommonAction)
  | ({
      kind: "set_translation"
      mode: "local"
      base_url: string
      model_name: string
      temperature?: number | null
      reasoning_effort?: ReasoningEffort | null
      reasoning_wire?: StoredReasoningWireKind | null
    } & TranslationCommonAction)
  | ({
      kind: "set_translation"
      mode: "custom"
      provider: {
        protocol: "openai" | "anthropic"
        base_url: string
        model_name: string
        api_key?: string
        keep_saved_key?: boolean
        temperature?: number | null
        reasoning_effort?: ReasoningEffort | null
      }
    } & TranslationCommonAction)

const errors: Record<string, string> = {
  CONFIG_REVISION_CONFLICT: "其他页面已修改配置。请刷新后重新核对。",
  MODEL_PROFILE_NAME_IN_USE: "已存在同名配置，请另取名字。",
  MODEL_PROFILE_IN_USE: "该配置仍在使用。先更换对应场景的模型。",
  MODEL_PROFILE_NOT_FOUND: "该配置已不存在。请刷新列表。",
  MODEL_NOT_CONFIGURED: "请输入可用的模型名称与服务密钥。",
  MODEL_ENDPOINT_INVALID: "服务地址不符合模型连接要求。",
  MODEL_VISION_UNSUPPORTED: "该本地模型不支持图像输入，不能设为「保留版式」接收方。",
  MODEL_REASONING_UNSUPPORTED: "当前服务或模型不支持所选的思考强度，请改选支持项或使用模型默认。",
  MODEL_TEMPERATURE_UNSUPPORTED: "当前模型不支持自定义温度，请改为使用模型默认。",
}

export type LocalTranslationDiscovery = {
  models: string[]
  capabilities: Record<string, ModelCapabilityInfo>
}

export function requestLocalTranslationModels(
  baseUrl: string,
  signal: AbortSignal,
  modelName?: string,
): Promise<LocalTranslationDiscovery> {
  return new Promise((resolve, reject) => {
    const id = "translation-models-" + crypto.randomUUID()
    let timer: ReturnType<typeof setTimeout> | undefined
    const cleanup = () => {
      clearTimeout(timer)
      chrome.runtime.onMessage.removeListener(receive)
      signal.removeEventListener("abort", cancel)
    }
    const fail = (detail: string) => { cleanup(); reject(new Error(detail)) }
    const cancel = () => fail("已取消读取本机模型。")
    const receive = (reply: any) => {
      if (reply?.id !== id) return
      if (reply.type === "model.translation.models" && Array.isArray(reply.models)) {
        cleanup()
        const models = reply.models.filter((name: unknown) => typeof name === "string")
        const rawCaps = reply.capabilities && typeof reply.capabilities === "object" && !Array.isArray(reply.capabilities)
          ? reply.capabilities as Record<string, ModelCapabilityInfo>
          : {}
        resolve({ models, capabilities: rawCaps })
      } else if (reply.type === "error") fail(errors[reply.error] || "未能读取本机模型，仍可手动填写名称。")
    }
    if (signal.aborted) { cancel(); return }
    chrome.runtime.onMessage.addListener(receive)
    signal.addEventListener("abort", cancel, { once: true })
    timer = setTimeout(() => fail("读取本机模型超时，仍可手动填写名称。"), 8_000)
    try {
      chrome.runtime.sendMessage({
        type: "model.translation.models",
        id,
        base_url: baseUrl,
        ...(modelName?.trim() ? { model_name: modelName.trim() } : {}),
      }).then(reply => {
        if (reply?.ok === false) fail(reply.error || "未发送，请检查 Companion 连接。")
      }, () => fail("连接中断。"))
    } catch { fail("连接不可用。") }
  })
}

export function requestModelCenter(signal: AbortSignal, save?: { action: ModelCenterAction; config_revision: string }): Promise<ModelCenterState> {
  return new Promise((resolve, reject) => {
    const id = "model-center-" + crypto.randomUUID()
    let timer: ReturnType<typeof setTimeout> | undefined
    const cleanup = () => {
      clearTimeout(timer)
      chrome.runtime.onMessage.removeListener(receive)
      signal.removeEventListener("abort", cancel)
    }
    const fail = (detail: string) => { cleanup(); reject(new Error(detail)) }
    const cancel = () => fail("已取消等待，请核对当前配置。")
    const receive = (reply: any) => {
      if (reply?.id !== id) return
      if (reply.type === "model.center.state" && typeof reply.config_revision === "string" && Array.isArray(reply.model_center?.profiles)) {
        cleanup()
        resolve(reply as ModelCenterState)
      } else if (reply.type === "error") {
        fail(errors[reply.error] || "模型配置操作失败，请检查输入或刷新后重试。")
      }
    }
    if (signal.aborted) { cancel(); return }
    chrome.runtime.onMessage.addListener(receive)
    signal.addEventListener("abort", cancel, { once: true })
    timer = setTimeout(() => fail(save ? "保存结果未确认，请刷新核对。" : "未收到模型配置，请重试。"), 15_000)
    try {
      chrome.runtime.sendMessage(save ? { type: "model.center.save", id, ...save } : { type: "model.center.get", id }).then(reply => {
        if (reply?.ok === false) fail(reply.error || "未发送，请检查 Companion 连接。")
      }, () => fail("连接中断，请核对当前配置。"))
    } catch { fail("连接不可用。") }
  })
}
