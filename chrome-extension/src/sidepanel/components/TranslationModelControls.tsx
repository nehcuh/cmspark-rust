import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react"
import { useAgentStore } from "../store/agentStore"
import {
  hasNativeTaskProfiles,
  isNativeModelEndpoint,
  requestLocalTranslationModels,
  requestModelCenter,
  type EffectiveTranslationWireParams,
  type ModelCapabilityInfo,
  type ModelCenterAction,
  type ModelCenterState,
  type ModelProfile,
  type StoredReasoningWireKind,
  type TranslationInheritTarget,
  type TranslationLayoutReceiver,
  type TranslationModelView,
} from "../utils/model-center"
import { nativeChatLabels } from "../utils/native-chat"
import {
  effortLevels,
  likelyMultimodal,
  modelSpec,
  modelSuggestions,
  remoteModelCapability,
  supportsTemperature,
  type ReasoningEffort,
} from "../utils/reasoning-effort"
import type { ModelCenterSyncReceipt } from "./ModelCenterControls"
import { tokens } from "../ui/tokens"

type DedicatedMode = "local" | "custom" | "profile"
type TempMode = "default" | "custom"

type CommonDraft = {
  layout_receiver: TranslationLayoutReceiver
  /** Empty string = inherit vision timeout; otherwise seconds string (10..300). */
  layout_timeout_sec: string
}

type Draft =
  | ({ mode: "inherit"; inherit_target: TranslationInheritTarget } & CommonDraft)
  | ({ mode: "profile"; profile_id: string } & CommonDraft)
  | ({
      mode: "local"
      base_url: string
      model_name: string
      temperature_mode: TempMode
      temperature_text: string
      reasoning_effort: ReasoningEffort | ""
      reasoning_wire: StoredReasoningWireKind | ""
    } & CommonDraft)
  | ({
      mode: "custom"
      protocol: "openai" | "anthropic"
      base_url: string
      model_name: string
      api_key: string
      temperature_mode: TempMode
      temperature_text: string
      reasoning_effort: ReasoningEffort | ""
    } & CommonDraft)

const localDefault = "http://127.0.0.1:11434/v1"
const LAYOUT_TIMEOUT_MIN_SEC = 10
const LAYOUT_TIMEOUT_MAX_SEC = 300
const DEFAULT_VISION_TIMEOUT_MS = 30_000

const EFFORT_LABELS: Record<ReasoningEffort, string> = {
  none: "关闭",
  minimal: "最低",
  low: "低",
  medium: "中",
  high: "高",
  xhigh: "极高",
  max: "最高",
}

function parseTemperature(mode: TempMode, text: string): { ok: true; value: number | null } | { ok: false } {
  if (mode === "default") return { ok: true, value: null }
  const trimmed = text.trim()
  if (!trimmed) return { ok: false }
  const num = Number(trimmed)
  if (!Number.isFinite(num) || num < 0 || num > 2) return { ok: false }
  return { ok: true, value: num }
}

function parseLayoutTimeoutMs(text: string): { ok: true; value: number | null } | { ok: false } {
  const trimmed = text.trim()
  if (!trimmed) return { ok: true, value: null }
  const num = Number(trimmed)
  if (!Number.isFinite(num) || !Number.isInteger(num) || num < LAYOUT_TIMEOUT_MIN_SEC || num > LAYOUT_TIMEOUT_MAX_SEC) {
    return { ok: false }
  }
  return { ok: true, value: num * 1000 }
}

function formatTimeoutSec(ms: number | null | undefined): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms <= 0) return ""
  return String(Math.round(ms / 1000))
}

function fallbackLocalCapability(baseUrl: string, modelName: string): ModelCapabilityInfo {
  const trimmed = modelName.trim()
  const spec = modelSpec("openai", baseUrl.trim(), trimmed)
  const temperature_supported = supportsTemperature("openai", baseUrl.trim(), trimmed)
  const visionSupported = spec?.imageInput ? true : likelyMultimodal(trimmed, baseUrl.trim())
  const vision = visionSupported ? "supported" : "unsupported"
  const vision_source = spec?.imageInput ? "catalog" : "heuristic"
  if (spec) {
    if (spec.support === "unsupported") {
      return { model_name: trimmed, vision, vision_source, reasoning_mode: "unsupported", reasoning_levels: [], reasoning_wire: "none", reasoning_source: "catalog", temperature_supported }
    }
    if (spec.support === "switch" || spec.support === "adaptive-switch") {
      return { model_name: trimmed, vision, vision_source, reasoning_mode: "toggle", reasoning_levels: ["none", "high"], reasoning_wire: "catalog", reasoning_source: "catalog", temperature_supported }
    }
    return { model_name: trimmed, vision, vision_source, reasoning_mode: "levels", reasoning_levels: [...effortLevels[spec.support]], reasoning_wire: "catalog", reasoning_source: "catalog", temperature_supported }
  }
  return {
    model_name: trimmed,
    vision,
    vision_source,
    reasoning_mode: "unknown",
    reasoning_levels: [],
    reasoning_wire: "none",
    reasoning_source: "unknown",
    temperature_supported,
  }
}

function fromView(translation: TranslationModelView | undefined): Draft {
  const layout_timeout_sec = formatTimeoutSec(translation?.layout_timeout_ms)
  const layout_receiver: TranslationLayoutReceiver = translation?.mode === "local" && translation.layout_receiver === "local" ? "local" : "vision"
  if (translation?.mode === "profile") {
    return { mode: "profile", profile_id: translation.profile_id ?? "", layout_receiver: "vision", layout_timeout_sec }
  }
  if (translation?.mode === "local") {
    const temp = translation.local?.temperature
    const hasTemp = typeof temp === "number" && Number.isFinite(temp)
    return {
      mode: "local",
      base_url: translation.local?.base_url || localDefault,
      model_name: translation.local?.model_name || "",
      temperature_mode: hasTemp ? "custom" : "default",
      temperature_text: hasTemp ? String(temp) : "0",
      reasoning_effort: translation.local?.reasoning_effort ?? "",
      reasoning_wire: translation.local?.reasoning_wire ?? "",
      layout_receiver,
      layout_timeout_sec,
    }
  }
  if (translation?.mode === "custom" && translation.custom) {
    const temp = translation.custom.temperature
    const hasTemp = typeof temp === "number" && Number.isFinite(temp)
    return {
      mode: "custom",
      protocol: translation.custom.protocol,
      base_url: translation.custom.base_url,
      model_name: translation.custom.model_name,
      api_key: "",
      temperature_mode: hasTemp ? "custom" : "default",
      temperature_text: hasTemp ? String(temp) : "0",
      reasoning_effort: translation.custom.reasoning_effort ?? "",
      layout_receiver: "vision",
      layout_timeout_sec,
    }
  }
  const inherit_target: TranslationInheritTarget = translation?.legacy_inherit_minutes
    ? "meeting_minutes"
    : (translation?.inherit_target ?? "chat")
  return { mode: "inherit", inherit_target, layout_receiver: "vision", layout_timeout_sec }
}

function sameDraft(draft: Draft, saved: Draft): boolean {
  if (draft.mode !== saved.mode) return false
  if (draft.layout_timeout_sec.trim() !== saved.layout_timeout_sec.trim()) return false
  if (draft.layout_receiver !== saved.layout_receiver) return false
  if (draft.mode === "inherit" && saved.mode === "inherit") return draft.inherit_target === saved.inherit_target
  if (draft.mode === "profile" && saved.mode === "profile") return draft.profile_id === saved.profile_id
  if (draft.mode === "local" && saved.mode === "local") {
    return draft.base_url.trim() === saved.base_url &&
      draft.model_name.trim() === saved.model_name &&
      draft.temperature_mode === saved.temperature_mode &&
      (draft.temperature_mode === "default" || draft.temperature_text.trim() === saved.temperature_text.trim()) &&
      draft.reasoning_effort === saved.reasoning_effort
  }
  if (draft.mode === "custom" && saved.mode === "custom") {
    return !draft.api_key.trim() &&
      draft.protocol === saved.protocol &&
      draft.base_url.trim() === saved.base_url &&
      draft.model_name.trim() === saved.model_name &&
      draft.temperature_mode === saved.temperature_mode &&
      (draft.temperature_mode === "default" || draft.temperature_text.trim() === saved.temperature_text.trim()) &&
      draft.reasoning_effort === saved.reasoning_effort
  }
  return false
}

function sameLocalIdentity(draft: Draft, savedView: TranslationModelView | undefined): boolean {
  if (draft.mode !== "local" || savedView?.mode !== "local" || !savedView.local) return false
  return draft.base_url.trim() === savedView.local.base_url && draft.model_name.trim() === savedView.local.model_name
}

type LocalProbeState = "verified" | "probing" | "unreachable"

function toAction(
  draft: Draft,
  profiles: ModelProfile[],
  savedView: TranslationModelView | undefined,
  localCap?: ModelCapabilityInfo,
  localProbeState?: LocalProbeState,
): { action: ModelCenterAction } | { error: string } {
  const parsedTimeout = parseLayoutTimeoutMs(draft.layout_timeout_sec)
  if (!parsedTimeout.ok) {
    return { error: `截图翻译超时请填写 ${LAYOUT_TIMEOUT_MIN_SEC} 到 ${LAYOUT_TIMEOUT_MAX_SEC} 之间的整数秒，或留空沿用看图超时。` }
  }
  const timeoutField = { layout_timeout_ms: parsedTimeout.value }
  if (draft.mode === "inherit") {
    return { action: { kind: "set_translation", mode: "inherit", inherit_target: draft.inherit_target, layout_receiver: "vision", ...timeoutField } }
  }
  if (draft.mode === "profile") {
    return draft.profile_id && profiles.some(profile => profile.id === draft.profile_id)
      ? { action: { kind: "set_translation", mode: "profile", profile_id: draft.profile_id, layout_receiver: "vision", ...timeoutField } }
      : { error: "请选择一个已保存的模型配置。" }
  }
  if (draft.mode === "local") {
    const base_url = draft.base_url.trim()
    const model_name = draft.model_name.trim()
    if (!base_url || !model_name) return { error: "请填写本机地址和模型名称。" }
    const cap = localCap ?? fallbackLocalCapability(base_url, model_name)
    const sameSaved = sameLocalIdentity(draft, savedView)
    const verified = localProbeState === "verified"
    const preserveSavedLayout = !verified && sameSaved && savedView?.layout_receiver === "local"
    if (draft.layout_receiver === "local" && cap.vision !== "supported" && !preserveSavedLayout) {
      return { error: "当前本地模型不支持图像输入，不能设为「保留版式」接收方。" }
    }
    const preserveSavedTemp = !verified && sameSaved && typeof savedView?.local?.temperature === "number"
    const parsedTemp = (cap.temperature_supported || preserveSavedTemp)
      ? parseTemperature(draft.temperature_mode, draft.temperature_text)
      : draft.temperature_mode === "custom"
        ? { ok: false as const }
        : { ok: true as const, value: null }
    if (!parsedTemp.ok) {
      return {
        error: !cap.temperature_supported && !preserveSavedTemp
          ? "当前本地模型不支持自定义温度，请先改选「使用模型默认」后再保存。"
          : "温度请输入 0 到 2 之间的数值。",
      }
    }
    let effort: ReasoningEffort | null = null
    let wire: StoredReasoningWireKind | null = null
    if (draft.reasoning_effort) {
      if (cap.reasoning_levels.includes(draft.reasoning_effort) && cap.reasoning_wire !== "none") {
        effort = draft.reasoning_effort
        wire = cap.reasoning_wire
      } else if (!verified && sameSaved && savedView?.local?.reasoning_effort === draft.reasoning_effort) {
        // Keep the previously saved value intact when only editing timeout or while capability probe hasn't settled;
        // Companion's live probe validates it authoritatively on save and strips unsupported params on send.
        effort = draft.reasoning_effort
        wire = (draft.reasoning_wire || savedView.local.reasoning_wire || null) as StoredReasoningWireKind | null
      } else {
        return { error: "已保存或所选的思考强度不被当前本地模型支持，请先改选「使用模型默认」或受支持的档位后再保存。" }
      }
    }
    return {
      action: {
        kind: "set_translation",
        mode: "local",
        base_url,
        model_name,
        temperature: parsedTemp.value,
        reasoning_effort: effort,
        reasoning_wire: wire,
        layout_receiver: draft.layout_receiver,
        ...timeoutField,
      },
    }
  }
  const base_url = draft.base_url.trim()
  const model_name = draft.model_name.trim()
  const api_key = draft.api_key.trim()
  const canKeepSavedKey = !!savedView?.custom?.has_key &&
    savedView.mode === "custom" &&
    savedView.custom.base_url === base_url &&
    savedView.custom.protocol === draft.protocol
  if (!base_url || !model_name || (!api_key && !canKeepSavedKey)) {
    return { error: "请填写模型名称、服务地址和密钥。" }
  }
  const cap = remoteModelCapability(draft.protocol, base_url, model_name)
  const parsedTemp = cap.temperature_supported
    ? parseTemperature(draft.temperature_mode, draft.temperature_text)
    : { ok: true as const, value: null }
  if (!parsedTemp.ok) return { error: "温度请输入 0 到 2 之间的数值。" }
  const effort = draft.reasoning_effort && cap.reasoning_levels.includes(draft.reasoning_effort)
    ? draft.reasoning_effort
    : null
  return {
    action: {
      kind: "set_translation",
      mode: "custom",
      provider: {
        protocol: draft.protocol,
        base_url,
        model_name,
        ...(api_key ? { api_key } : { keep_saved_key: true }),
        temperature: parsedTemp.value,
        reasoning_effort: effort,
      },
      layout_receiver: "vision",
      ...timeoutField,
    },
  }
}

export type ConfigSaveReceipt = { baseRevision: string; appliedRevision: string }
export type TranslationFooterControl = { dirty: boolean; busy: boolean; save: (receipt?: ConfigSaveReceipt) => Promise<ModelCenterState | false>; error?: string }

export function TranslationModelControls({ active, onFooterSave, syncedModelCenter }: {
  active: boolean
  onFooterSave?: (control: TranslationFooterControl | null) => void
  syncedModelCenter?: ModelCenterSyncReceipt | null
}) {
  const { state } = useAgentStore()
  const connected = state.connectionState === "connected"
  const [snapshot, setSnapshot] = useState<ModelCenterState | null>(null)
  const snapshotRef = useRef<ModelCenterState | null>(null)
  snapshotRef.current = snapshot
  const baseRevisionRef = useRef<string | null>(null)
  const [draft, setDraft] = useState<Draft>({ mode: "inherit", inherit_target: "chat", layout_receiver: "vision", layout_timeout_sec: "" })
  const [error, setError] = useState("")
  const [status, setStatus] = useState("")
  const [busy, setBusy] = useState(false)
  const [discovery, setDiscovery] = useState<{
    models: string[]
    capabilities: Record<string, ModelCapabilityInfo>
    message: string
    failed?: boolean
  } | null>(null)
  const [probingModel, setProbingModel] = useState(false)
  const discoveryRequest = useRef<AbortController | null>(null)
  const probeRequest = useRef<AbortController | null>(null)
  const probedKeyRef = useRef<string | null>(null)
  const request = useRef<AbortController | null>(null)
  const view = snapshot?.model_center
  const native = !!state.config.native_approval_policy || hasNativeTaskProfiles(view)
  const saved = fromView(view?.translation)
  const dirty = !!view && !sameDraft(draft, saved)

  const dirtyRef = useRef(false)
  dirtyRef.current = dirty
  const localAddress = draft.mode === "local" ? draft.base_url.trim() : null
  const localModelName = draft.mode === "local" ? draft.model_name.trim() : null
  const sameSavedLocal = sameLocalIdentity(draft, view?.translation)
  const localStart = native && view?.main_model?.base_url ? view.main_model.base_url : localDefault
  const canLoadLocal = !native || !!localAddress && isNativeModelEndpoint(localAddress) &&
    (view?.main_model?.base_url === localAddress || view?.translation?.local?.base_url === localAddress ||
      view?.profiles.some(profile => profile.base_url === localAddress))
  const visible = state.settingsOpen && active

  const updateDraft = (next: Draft, nextStatus = "") => {
    setDraft(next)
    setError("")
    setStatus(nextStatus)
  }

  useEffect(() => {
    setDiscovery(null)
    probedKeyRef.current = null
    setProbingModel(false)
    return () => {
      discoveryRequest.current?.abort()
      probeRequest.current?.abort()
    }
  }, [localAddress, visible, connected])

  // Auto-probe the exact selected local model's verifiable capabilities from the loopback server.
  // Fires immediately (0ms) for the saved local target on open/reopen, and debounces (220ms) while editing.
  useEffect(() => {
    // The desktop returns model names only, and permits explicit listing of saved receivers.
    if (native || !visible || !connected || draft.mode !== "local" || !localAddress || !localModelName) return
    const key = `${localAddress}\0${localModelName}`
    if (probedKeyRef.current === key) return
    probedKeyRef.current = key
    const delay = sameSavedLocal ? 0 : 220
    setProbingModel(true)
    const timer = setTimeout(() => {
      probeRequest.current?.abort()
      const controller = new AbortController()
      probeRequest.current = controller
      void requestLocalTranslationModels(localAddress, controller.signal, localModelName).then(result => {
        if (controller.signal.aborted) return
        setDiscovery(prev => ({
          models: result.models.length ? result.models : (prev?.models ?? []),
          capabilities: { ...(prev?.capabilities ?? {}), ...result.capabilities },
          message: prev?.message ?? "",
          failed: false,
        }))
      }).catch(() => {
        if (controller.signal.aborted) return
        setDiscovery(prev => ({
          models: prev?.models ?? [],
          capabilities: prev?.capabilities ?? {},
          message: prev?.message ?? "",
          failed: true,
        }))
      }).finally(() => {
        if (probeRequest.current === controller) {
          probeRequest.current = null
          setProbingModel(false)
        }
      })
    }, delay)
    return () => {
      clearTimeout(timer)
      probeRequest.current?.abort()
      if (probedKeyRef.current === key && !discovery?.capabilities[localModelName]) {
        probedKeyRef.current = null
      }
    }
  }, [native, visible, connected, draft.mode, localAddress, localModelName, sameSavedLocal])

  useEffect(() => {
    if (!syncedModelCenter || !snapshotRef.current) return
    const current = snapshotRef.current
    const { baseRevision, state: next } = syncedModelCenter
    if (next.config_revision === current.config_revision) return
    const bindingsUnchanged =
      JSON.stringify(current.model_center.translation) === JSON.stringify(next.model_center.translation) &&
      current.model_center.chat_profile_id === next.model_center.chat_profile_id &&
      current.model_center.meeting_minutes_profile_id === next.model_center.meeting_minutes_profile_id
    const canAdvanceBaseline = baseRevisionRef.current === baseRevision && bindingsUnchanged
    snapshotRef.current = next
    setSnapshot(next)
    if (!dirtyRef.current) {
      baseRevisionRef.current = next.config_revision
      setDraft(fromView(next.model_center.translation))
    } else if (canAdvanceBaseline) {
      baseRevisionRef.current = next.config_revision
    }
  }, [syncedModelCenter])

  const run = useCallback(async (action?: ModelCenterAction, receipt?: ConfigSaveReceipt, options?: { preserveBaseline?: boolean }) => {
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setBusy(true); setError(""); setStatus("")
    try {
      const base = baseRevisionRef.current ?? snapshotRef.current?.config_revision
      let next = await requestModelCenter(controller.signal)
      if (controller.signal.aborted) return
      if (action) {
        if (hasNativeTaskProfiles(next.model_center) && action.kind === "set_translation" && action.mode === "custom") {
          throw new Error("独立翻译仅支持本机服务。使用远程模型时请选择跟随主对话模型。")
        }
        const followsOwnSave = receipt && receipt.baseRevision === base && receipt.appliedRevision === next.config_revision
        if (base !== next.config_revision && !followsOwnSave) {
          snapshotRef.current = next
          baseRevisionRef.current = next.config_revision
          setSnapshot(next)
          throw new Error("模型配置已在别处更改，请核对后重试。")
        }
        next = await requestModelCenter(controller.signal, { action, config_revision: next.config_revision })
      }
      if (controller.signal.aborted) return
      snapshotRef.current = next
      setSnapshot(next)
      if (action || !dirtyRef.current) {
        baseRevisionRef.current = next.config_revision
        setDraft(fromView(next.model_center.translation))
      } else if (!options?.preserveBaseline) {
        baseRevisionRef.current = next.config_revision
        if (base !== next.config_revision) setStatus("配置已更新，已保留翻译草稿，请核对后保存。")
      } else if (base !== next.config_revision) {
        setStatus("配置已在别处更新，已保留翻译草稿，请核对后刷新再保存。")
      }
      if (action) setStatus("已保存并核对翻译模型。")
      return next
    } catch (cause) {
      if (!controller.signal.aborted) setError(cause instanceof Error ? cause.message : "未确认配置结果。")
    } finally {
      if (request.current === controller) { request.current = null; setBusy(false) }
    }
  }, [])

  useEffect(() => {
    if (!state.settingsOpen || !connected) {
      request.current?.abort()
      if (!state.settingsOpen) {
        setDraft(fromView(snapshotRef.current?.model_center.translation))
        setError("")
        setStatus("")
        baseRevisionRef.current = snapshotRef.current?.config_revision ?? null
      }
    } else if (active && !request.current) {
      void run(undefined, undefined, { preserveBaseline: dirtyRef.current })
    }
  }, [active, connected, run, state.settingsOpen])
  useEffect(() => () => { request.current?.abort(); request.current = null }, [])

  const discoveredLocalCap: ModelCapabilityInfo | undefined = draft.mode === "local" && draft.model_name.trim()
    ? discovery?.capabilities[draft.model_name.trim()]
    : undefined

  const localProbeState: LocalProbeState | undefined = draft.mode === "local" && draft.model_name.trim()
    ? (discoveredLocalCap
        ? (discoveredLocalCap.server_reachable === false ? "unreachable" : "verified")
        : discovery?.failed
          ? "unreachable"
          : (probingModel || (visible && connected && !!localAddress))
            ? "probing"
            : "unreachable")
    : undefined

  const activeLocalCap: ModelCapabilityInfo | undefined = draft.mode === "local" && draft.model_name.trim()
    ? (discoveredLocalCap ?? fallbackLocalCapability(draft.base_url, draft.model_name))
    : undefined

  const activeCustomCap: ModelCapabilityInfo | undefined = draft.mode === "custom"
    ? remoteModelCapability(draft.protocol, draft.base_url, draft.model_name)
    : undefined

  const submit = async (receipt?: ConfigSaveReceipt): Promise<ModelCenterState | false> => {
    if (native && (draft.mode === "custom" || (draft.mode === "local" && !isNativeModelEndpoint(draft.base_url.trim())))) {
      setError("独立翻译请使用带端口的本机地址，例如 http://127.0.0.1:8000/v1。")
      return false
    }
    const profiles = snapshotRef.current?.model_center.profiles ?? []
    const built = toAction(draft, profiles, snapshotRef.current?.model_center.translation, activeLocalCap, localProbeState)
    if ("error" in built || !connected || busy || !snapshotRef.current) {
      setError("error" in built ? built.error : "未确认配置结果。")
      return false
    }
    return await run(built.action, receipt) ?? false
  }

  useEffect(() => {
    if (!onFooterSave) return
    onFooterSave(dirty ? { dirty: true, busy: busy || !connected || !snapshot, error, save: submit } : null)
    return () => onFooterSave(null)
  }, [onFooterSave, dirty, busy, connected, snapshot, error, draft, activeLocalCap, localProbeState, native])

  const loadLocal = async (targetModel?: string) => {
    if (localAddress === null || !canLoadLocal) return
    discoveryRequest.current?.abort()
    const controller = new AbortController()
    discoveryRequest.current = controller
    try {
      const result = await requestLocalTranslationModels(localAddress || localDefault, controller.signal, targetModel)
      if (!controller.signal.aborted) {
        if (targetModel?.trim()) probedKeyRef.current = `${localAddress}\0${targetModel.trim()}`
        setDiscovery({
          models: result.models,
          capabilities: result.capabilities,
          message: result.models.length ? `读到 ${result.models.length} 个本机模型。` : "没有读到模型列表，可以手动填写名称。",
          failed: false,
        })
      }
    } catch (cause) {
      if (!controller.signal.aborted) {
        setDiscovery({
          models: [],
          capabilities: {},
          message: cause instanceof Error ? cause.message : "未能读取本机模型。",
          failed: true,
        })
      }
    } finally {
      if (discoveryRequest.current === controller) discoveryRequest.current = null
    }
  }

  const mainModel = view?.main_model
  const mainFallbackName = state.companionConfig?.model_name || state.config.model_name
  const chat = connected && state.nativeChat
  const mainDisplay = native
    ? chat && chat.ready ? `${chat.model_name} · ${nativeChatLabels[chat.protocol]}` : "请在桌面端核对当前模型"
    : mainModel
    ? (mainModel.has_key
        ? [mainModel.profile_name, mainModel.model_name, mainModel.base_url].filter(Boolean).join(" · ")
        : "主对话模型未就绪")
    : (mainFallbackName ? mainFallbackName : "主对话模型未配置")

  const minutesProfile = view?.meeting_minutes_profile_id
    ? view.profiles.find(profile => profile.id === view.meeting_minutes_profile_id)
    : undefined
  const legacyMinutesDisplay = minutesProfile?.has_key
    ? [minutesProfile.name, minutesProfile.model_name, minutesProfile.base_url].filter(Boolean).join(" · ")
    : "旧版会议纪要模型未就绪"

  const savedProfile = view?.translation?.mode === "profile"
    ? view.profiles.find(profile => profile.id === view.translation?.profile_id)
    : undefined
  const summary = view?.translation?.mode === "profile"
    ? (savedProfile && (native ? !!savedProfile.model_name && isNativeModelEndpoint(savedProfile.base_url) : savedProfile.has_key)
      ? savedProfile.name : "所选配置未就绪")
    : view?.translation?.mode === "local"
      ? (view.translation.local?.base_url && view.translation.local?.model_name ? `本地模型 · ${view.translation.local.model_name}` : "本地模型未就绪")
    : view?.translation?.mode === "custom"
      ? (view.translation.custom?.has_key && view.translation.custom.model_name ? `远程模型 · ${view.translation.custom.model_name}` : "远程模型未就绪")
    : view?.translation?.legacy_inherit_minutes
      ? `沿用旧设置（会议纪要）· ${legacyMinutesDisplay}`
    : `跟随主对话模型 · ${mainDisplay}`

  const selectedProfileId = draft.mode === "profile" && view?.profiles.some(profile => profile.id === draft.profile_id)
    ? draft.profile_id
    : ""

  const topMode: "inherit" | "dedicated" = draft.mode === "inherit" ? "inherit" : "dedicated"
  const dedicatedMode: DedicatedMode = draft.mode === "inherit" ? "local" : draft.mode
  const configuredVision = view?.configured_vision
  const visionLabel = configuredVision ? `${configuredVision.model_name} · ${configuredVision.base_url}` : ""
  const localVisionSupported = draft.mode === "local" && !!draft.model_name.trim() && activeLocalCap?.vision === "supported"

  const inheritedVisionTimeoutMs = view?.translation?.inherited_vision_timeout_ms ?? state.config.vision_timeout_ms ?? DEFAULT_VISION_TIMEOUT_MS
  const inheritedVisionTimeoutSec = Math.max(1, Math.round(inheritedVisionTimeoutMs / 1000))
  const parsedDraftTimeout = parseLayoutTimeoutMs(draft.layout_timeout_sec)
  const effectiveTimeoutSec = parsedDraftTimeout.ok && parsedDraftTimeout.value !== null
    ? Math.round(parsedDraftTimeout.value / 1000)
    : inheritedVisionTimeoutSec

  const switchTopMode = (nextTop: "inherit" | "dedicated") => {
    const common: CommonDraft = { layout_receiver: "vision", layout_timeout_sec: draft.layout_timeout_sec }
    if (nextTop === "inherit") {
      const target: TranslationInheritTarget = view?.translation?.legacy_inherit_minutes && saved.mode === "inherit"
        ? saved.inherit_target
        : "chat"
      updateDraft({ mode: "inherit", inherit_target: target, ...common })
      return
    }
    // Switching to dedicated restores the previously saved dedicated mode if any, otherwise starts with local.
    if (saved.mode !== "inherit" && (!native || saved.mode !== "custom")) {
      updateDraft({ ...saved, layout_timeout_sec: draft.layout_timeout_sec })
    } else {
      updateDraft({
        mode: "local",
        base_url: view?.translation?.local?.base_url || localStart,
        model_name: view?.translation?.local?.model_name || "",
        temperature_mode: "default",
        temperature_text: "0",
        reasoning_effort: "",
        reasoning_wire: "",
        ...common,
      })
    }
  }

  const switchDedicatedMode = (nextSub: DedicatedMode) => {
    const common: CommonDraft = { layout_receiver: "vision", layout_timeout_sec: draft.layout_timeout_sec }
    if (nextSub === "profile") {
      const savedId = view?.translation?.mode === "profile" && view.profiles.some(profile => profile.id === view.translation?.profile_id)
        ? (view.translation.profile_id ?? "")
        : ""
      updateDraft({ mode: "profile", profile_id: savedId, ...common })
    } else if (nextSub === "local") {
      if (saved.mode === "local") {
        updateDraft({ ...saved, layout_timeout_sec: draft.layout_timeout_sec })
      } else {
        updateDraft({
          mode: "local",
          base_url: view?.translation?.local?.base_url || localStart,
          model_name: view?.translation?.local?.model_name || "",
          temperature_mode: "default",
          temperature_text: "0",
          reasoning_effort: "",
          reasoning_wire: "",
          ...common,
        })
      }
    } else if (!native) {
      if (saved.mode === "custom") {
        updateDraft({ ...saved, layout_timeout_sec: draft.layout_timeout_sec })
      } else {
        updateDraft({
          mode: "custom",
          protocol: "openai",
          base_url: "",
          model_name: "",
          api_key: "",
          temperature_mode: "default",
          temperature_text: "0",
          reasoning_effort: "",
          ...common,
        })
      }
    }
  }

  const updateLocalIdentity = (patch: { base_url?: string; model_name?: string }) => {
    if (draft.mode !== "local") return
    const nextUrl = patch.base_url ?? draft.base_url
    const nextModel = patch.model_name ?? draft.model_name
    const nextCap = (nextUrl.trim() === draft.base_url.trim() ? discovery?.capabilities[nextModel.trim()] : undefined) ??
      fallbackLocalCapability(nextUrl, nextModel)
    const stripped: string[] = []
    let nextEffort: ReasoningEffort | "" = draft.reasoning_effort
    let nextWire: StoredReasoningWireKind | "" = draft.reasoning_wire
    if (nextEffort && (!nextCap.reasoning_levels.includes(nextEffort) || nextCap.reasoning_wire === "none")) {
      nextEffort = ""
      nextWire = ""
      stripped.push("思考强度")
    } else if (nextEffort && nextCap.reasoning_wire !== "none") {
      nextWire = nextCap.reasoning_wire
    }
    let nextTempMode: TempMode = draft.temperature_mode
    if (nextTempMode === "custom" && !nextCap.temperature_supported) {
      nextTempMode = "default"
      stripped.push("温度")
    }
    let nextLayout: TranslationLayoutReceiver = draft.layout_receiver
    if (nextLayout === "local" && nextCap.vision !== "supported") {
      nextLayout = "vision"
      stripped.push("「保留版式」接收方")
    }
    updateDraft(
      {
        ...draft,
        base_url: nextUrl,
        model_name: nextModel,
        reasoning_effort: nextEffort,
        reasoning_wire: nextWire,
        temperature_mode: nextTempMode,
        layout_receiver: nextLayout,
      },
      stripped.length ? `切换模型后已重置不兼容项：${stripped.join("、")}。` : "",
    )
  }

  const updateCustomIdentity = (patch: { protocol?: "openai" | "anthropic"; base_url?: string; model_name?: string }) => {
    if (draft.mode !== "custom") return
    const nextProtocol = patch.protocol ?? draft.protocol
    const nextUrl = patch.base_url ?? draft.base_url
    const nextModel = patch.model_name ?? draft.model_name
    const nextCap = remoteModelCapability(nextProtocol, nextUrl, nextModel)
    const stripped: string[] = []
    let nextTempMode: TempMode = draft.temperature_mode
    if (nextTempMode === "custom" && !nextCap.temperature_supported) {
      nextTempMode = "default"
      stripped.push("温度")
    }
    let nextEffort: ReasoningEffort | "" = draft.reasoning_effort
    if (nextEffort && !nextCap.reasoning_levels.includes(nextEffort)) {
      nextEffort = ""
      stripped.push("思考强度")
    }
    updateDraft(
      {
        ...draft,
        protocol: nextProtocol,
        base_url: nextUrl,
        model_name: nextModel,
        temperature_mode: nextTempMode,
        reasoning_effort: nextEffort,
      },
      stripped.length ? `切换模型后已重置不兼容项：${stripped.join("、")}。` : "",
    )
  }

  const renderTuningControls = (
    cap: ModelCapabilityInfo | undefined,
    tempMode: TempMode,
    tempText: string,
    effort: ReasoningEffort | "",
    onChangeTempMode: (mode: TempMode) => void,
    onChangeTempText: (text: string) => void,
    onChangeEffort: (value: ReasoningEffort | "") => void,
    isLocal: boolean,
  ) => {
    const tempSupported = cap ? cap.temperature_supported : true
    const reasoningMode = cap?.reasoning_mode ?? "unknown"
    const reasoningLevels = cap?.reasoning_levels ?? []
    const canTuneReasoning = (reasoningMode === "levels" || reasoningMode === "toggle") && reasoningLevels.length > 0
    const toggleOnly = reasoningMode === "toggle"
    const probeState: LocalProbeState | undefined = isLocal ? localProbeState : "verified"
    const hasEffortValue = effort !== ""
    const effortInVerifiedLevels = hasEffortValue && canTuneReasoning && reasoningLevels.includes(effort)
    const effortRefutedByServer = isLocal && hasEffortValue && probeState === "verified" && !effortInVerifiedLevels
    const effortPendingVerify = isLocal && hasEffortValue && probeState === "probing" && !effortInVerifiedLevels
    const effortUnreachable = isLocal && hasEffortValue && probeState === "unreachable" && !effortInVerifiedLevels
    const showSavedEffortFallback = hasEffortValue && !effortInVerifiedLevels
    const reasoningSelectValue = effortInVerifiedLevels || showSavedEffortFallback ? effort : ""
    const reasoningDisabled = !canTuneReasoning && !showSavedEffortFallback
    const tempRefutedByServer = isLocal && tempMode === "custom" && probeState === "verified" && !tempSupported
    const showSavedTemp = tempMode === "custom" && (tempSupported || tempRefutedByServer)
    const savedEffortTag = effortPendingVerify
      ? "已保存，核验能力中…"
      : effortUnreachable
        ? "已保存，暂未核验"
        : "已保存，当前服务不支持，发送时将省略"
    return <>
      <div style={styles.field}>
        <label htmlFor={`translation-${isLocal ? "local" : "custom"}-temp-mode`}>温度</label>
        <select
          id={`translation-${isLocal ? "local" : "custom"}-temp-mode`}
          style={styles.input}
          value={showSavedTemp ? "custom" : (tempSupported ? tempMode : "default")}
          disabled={!tempSupported && !tempRefutedByServer}
          onChange={event => onChangeTempMode(event.target.value === "custom" ? "custom" : "default")}
        >
          <option value="default">使用模型默认</option>
          {(tempSupported || tempRefutedByServer) && (
            <option value="custom">
              {tempRefutedByServer ? "自定义温度（已保存，当前服务不支持，发送时将省略）" : "自定义温度"}
            </option>
          )}
        </select>
      </div>
      {showSavedTemp && (
        <div style={styles.field}>
          <label htmlFor={`translation-${isLocal ? "local" : "custom"}-temp-value`}>温度数值</label>
          <input
            id={`translation-${isLocal ? "local" : "custom"}-temp-value`}
            style={styles.input}
            type="number"
            min={0}
            max={2}
            step={0.1}
            disabled={tempRefutedByServer}
            value={tempText}
            onChange={event => onChangeTempText(event.target.value)}
            placeholder="0"
          />
        </div>
      )}
      <p style={styles.note} role={tempRefutedByServer ? "alert" : undefined}>
        {tempRefutedByServer
          ? `已保存自定义温度 ${tempText || "0"}，但当前本地服务证实该模型不支持自定义温度；实际发送时将省略 temperature 字段，请改选「使用模型默认」后保存。`
          : !tempSupported
            ? "当前模型不支持自定义温度，请求不会发送 temperature 参数。"
            : tempMode === "default"
              ? "选择「使用模型默认」时不会发送 temperature 字段。"
              : "支持设置 0 到 2（保留显式 0），仅用于翻译请求，不影响主对话或其他用途。"}
      </p>

      <div style={styles.field}>
        <label htmlFor={`translation-${isLocal ? "local" : "custom"}-reasoning`}>思考强度</label>
        <select
          id={`translation-${isLocal ? "local" : "custom"}-reasoning`}
          style={styles.input}
          value={reasoningSelectValue}
          disabled={reasoningDisabled}
          data-capability-status={isLocal ? (probeState ?? "unknown") : "catalog"}
          onChange={event => onChangeEffort((event.target.value || "") as ReasoningEffort | "")}
        >
          <option value="">{canTuneReasoning || showSavedEffortFallback ? "使用模型默认" : "使用模型默认（不可调）"}</option>
          {showSavedEffortFallback && (
            <option value={effort}>
              {EFFORT_LABELS[effort]}（{savedEffortTag}）
            </option>
          )}
          {canTuneReasoning && reasoningLevels.map(level => (
            <option key={level} value={level}>
              {toggleOnly ? (level === "none" ? "关闭" : "开启") : EFFORT_LABELS[level]}
            </option>
          ))}
        </select>
      </div>
      <p style={styles.note} role={effortRefutedByServer ? "alert" : undefined} data-reasoning-verification={isLocal ? (probeState ?? "unknown") : "catalog"}>
        {effortRefutedByServer
          ? `已保存思考强度「${EFFORT_LABELS[effort]}」，但当前本地服务${cap?.model_listed === false ? "未提供该模型或已更换模型" : "未证实支持该档位"}；实际发送时将省略思考参数。请改选「使用模型默认」${canTuneReasoning ? "或受支持的档位" : ""}后保存。`
          : effortPendingVerify
            ? `已保存思考强度「${EFFORT_LABELS[effort]}」，正在向本地服务核验所选模型能力…`
            : effortUnreachable
              ? `已保存思考强度「${EFFORT_LABELS[effort]}」，暂未连接到本地服务核验；仅修改超时保存时将保留原值，实际发送前会按服务实时能力保护。`
              : reasoningMode === "toggle"
                ? `${isLocal ? "本地服务已核验：" : "该模型"}仅证实支持开启或关闭思考；选择「使用模型默认」时不发送思考参数。`
                : reasoningMode === "levels"
                  ? `${isLocal ? "本地服务已核验，" : ""}支持档位：${reasoningLevels.map(l => EFFORT_LABELS[l]).join(" / ")}；选择「使用模型默认」时不发送思考参数。`
                  : reasoningMode === "unsupported"
                    ? "当前模型不支持可调思考强度，请求不会发送思考参数。"
                    : isLocal
                      ? (probeState === "probing"
                          ? "正在向本地服务核对所选模型能力…"
                          : probeState === "unreachable"
                            ? "暂未连接到本地服务，未能核验思考能力；请求不会发送思考参数。"
                            : "未从本地服务或模型资料证实该模型的思考能力，请求不会发送思考参数。")
                      : "当前服务或模型未证实支持的思考强度参数，请求不会发送思考参数。"}
      </p>
    </>
  }

  const renderReferencedWireParams = (params: EffectiveTranslationWireParams | null | undefined, sourceLabel: string) => {
    if (!params) return null
    const tempText = params.temperature === null
      ? "温度：省略（当前模型不支持自定义温度）"
      : params.temperature_capped_from !== undefined
        ? `温度：${params.temperature}（${sourceLabel}为 ${params.temperature_capped_from}，翻译按上限 0.3 发送）`
        : `温度：${params.temperature}（沿用${sourceLabel}，上限 0.3）`
    const reasoningText = params.reasoning_effort !== null
      ? `思考强度：${EFFORT_LABELS[params.reasoning_effort]}（沿用「普通任务思考强度」${params.auxiliary_setting === "none" ? "不思考" : "轻度"}，不沿用主对话高思考档位）`
      : params.reasoning_source === "omitted_unsupported"
        ? "思考强度：省略（当前模型不支持可调思考强度）"
        : "思考强度：省略（当前服务/模型未证实思考参数，不发送）"
    return <p style={styles.note} data-referenced-wire-params="true">
      实际发送参数（仅沿用模型连接，不改变主对话设置）：{tempText}；{reasoningText}。如需独立调整温度或思考强度，请改用「单独设置翻译模型」里的本地或远程模型。
    </p>
  }

  return <div style={styles.root} data-model-center="translation">
    <p style={styles.note}>{native ? "桌面翻译可跟随主对话模型，也可指定本机服务。扩展截图翻译需本机模型，请在桌面端「任务模型」选择。"
      : "配置快速翻译、截图翻译与会议分段翻译使用的模型、参数及截图「保留版式」设置。"}</p>
    <p style={styles.note}>当前 {summary}</p>
    {!connected && <p role="status">连接 Companion 后可配置翻译模型。</p>}
    {connected && <button type="button" onClick={() => void run()} disabled={busy}>刷新配置</button>}
    {busy && <span role="status"> 正在核对配置…</span>}
    {error && <p role="alert">{error}</p>}
    {status && <p role="status">{status}</p>}
    {view && <fieldset style={styles.group} disabled={busy || !connected}>
      <legend>翻译用什么模型</legend>
      <div style={styles.field}>
        <label htmlFor="translation-top-mode">翻译模型方式</label>
        <select
          id="translation-top-mode"
          style={styles.input}
          value={topMode}
          onChange={event => switchTopMode(event.target.value === "dedicated" ? "dedicated" : "inherit")}
        >
          <option value="inherit">跟随主对话模型</option>
          <option value="dedicated">单独设置翻译模型</option>
        </select>
      </div>

      {draft.mode === "inherit" && <>
        <p style={styles.note}>当前主对话模型：{mainDisplay}。更换后只影响之后的翻译。</p>
        {renderReferencedWireParams(
          view.translation?.legacy_inherit_minutes && draft.inherit_target === "meeting_minutes" && view.meeting_minutes_profile_id
            ? view.translation.profile_translation_params?.[view.meeting_minutes_profile_id]
            : view.translation?.main_translation_params,
          view.translation?.legacy_inherit_minutes && draft.inherit_target === "meeting_minutes" ? "旧版会议纪要配置" : "主对话模型",
        )}
        {view.translation?.legacy_inherit_minutes && draft.inherit_target === "meeting_minutes" && (
          <div style={styles.noticeBox} role="status">
            <p style={styles.note}>
              旧版配置兼容提示：当前实际接收方仍为会议纪要模型（{legacyMinutesDisplay}）。未点击保存前不会切换接收方。
            </p>
            <div style={styles.buttonRow}>
              <button
                type="button"
                onClick={() => updateDraft({ ...draft, inherit_target: "chat" }, "已选择改为跟随主对话模型，点击保存后生效。")}
              >
                改为跟随主对话模型
              </button>
              {minutesProfile && (
                <button
                  type="button"
                  onClick={() => updateDraft({
                    mode: "profile",
                    profile_id: minutesProfile.id,
                    layout_receiver: "vision",
                    layout_timeout_sec: draft.layout_timeout_sec,
                  }, `已转为显式绑定「${minutesProfile.name}」，点击保存后生效。`)}
                >
                  转为显式绑定「{minutesProfile.name}」
                </button>
              )}
            </div>
          </div>
        )}
        {view.translation?.legacy_inherit_minutes && draft.inherit_target === "chat" && (
          <div style={styles.noticeBox} role="status">
            <p style={styles.note}>保存后将改为跟随主对话模型（{mainDisplay}），不再随会议纪要模型变化。</p>
            <button
              type="button"
              onClick={() => updateDraft({ ...draft, inherit_target: "meeting_minutes" })}
            >
              保持原会议纪要接收方
            </button>
          </div>
        )}
      </>}

      {draft.mode !== "inherit" && <>
        <div style={styles.field}>
          <label htmlFor="translation-dedicated-mode">单独设置方式</label>
          <select
            id="translation-dedicated-mode"
            style={styles.input}
            value={dedicatedMode}
            onChange={event => switchDedicatedMode(event.target.value as DedicatedMode)}
          >
            <option value="local">本地模型</option>
            {!native && <option value="custom">远程模型</option>}
            <option value="profile">从已保存的配置中选择</option>
          </select>
        </div>

        {draft.mode === "profile" && <>
          <div style={styles.field}>
            <label htmlFor="translation-saved-profile">已保存的配置</label>
            <select
              id="translation-saved-profile"
              style={styles.input}
              value={selectedProfileId}
              onChange={event => updateDraft({ ...draft, profile_id: event.target.value })}
            >
              <option value="">{view.profiles.length ? "请选择已保存的配置" : "还没有可复用的配置"}</option>
              {view.profiles.map(profile => <option key={profile.id} value={profile.id}>{profile.name} · {profile.model_name}</option>)}
            </select>
          </div>
          <p style={styles.note}>保留与已保存配置的引用关系，只用于翻译，不会改掉对话或纪要。</p>
          {selectedProfileId && renderReferencedWireParams(view.translation?.profile_translation_params?.[selectedProfileId], "已保存配置")}
        </>}

        {draft.mode === "local" && <>
          <label style={styles.field}>本机服务地址
            <input
              style={styles.input}
              type="url"
              value={draft.base_url}
              onChange={event => updateLocalIdentity({ base_url: event.target.value })}
              placeholder={localDefault}
            />
          </label>
          <label style={styles.field}>模型名称
            <input
              style={styles.input}
              list="translation-local-models"
              value={draft.model_name}
              onChange={event => updateLocalIdentity({ model_name: event.target.value })}
              placeholder="qwen2.5:7b"
            />
          </label>
          <datalist id="translation-local-models">{discovery?.models.map(name => <option key={name} value={name} />)}</datalist>
          <div style={styles.buttonRow}>
            <button type="button" disabled={!canLoadLocal} onClick={() => void loadLocal(draft.model_name.trim() || undefined)}>读取本机模型</button>
          </div>
          {discovery?.message && <p role={discovery.failed ? "alert" : "status"}>{discovery.message}</p>}
          {native ? <p style={styles.note}>仅支持免密的本机服务。新地址请先手动填写模型名称并保存，再读取模型列表。</p> : <>
          {activeLocalCap && (
            <p style={styles.note} data-local-vision-capability={activeLocalCap.vision}>
              图像输入能力：
              {activeLocalCap.vision === "supported"
                ? (activeLocalCap.vision_source === "server"
                    ? "已由本地服务证实支持图像输入，可用于截图「保留版式」。"
                    : "按模型名称识别为多模态，可用于截图「保留版式」（发送前由本地服务复核）。")
                : (localProbeState === "probing"
                    ? "正在向本地服务核验图像输入能力…"
                    : localProbeState === "unreachable"
                      ? "暂未连接到本地服务，未能核验图像输入能力。"
                      : activeLocalCap.vision_source === "server"
                        ? "本地服务证实为纯文本模型，不能接收截图用于「保留版式」。"
                        : "未证实支持图像输入，不能接收截图用于「保留版式」。")}
            </p>
          )}
          {renderTuningControls(
            activeLocalCap,
            draft.temperature_mode,
            draft.temperature_text,
            draft.reasoning_effort,
            mode => updateDraft({ ...draft, temperature_mode: mode, temperature_text: mode === "custom" ? (draft.temperature_text || "0") : draft.temperature_text }),
            text => updateDraft({ ...draft, temperature_text: text }),
            value => updateDraft({
              ...draft,
              reasoning_effort: value,
              reasoning_wire: value && activeLocalCap && activeLocalCap.reasoning_wire !== "none" ? activeLocalCap.reasoning_wire : "",
            }),
            true,
          )}
          <p style={styles.note}>只接受本机地址，例如 Ollama、LM Studio 或本机 OpenAI 兼容服务。密钥留在本机，不会写成云端密钥。</p>
          </>}
        </>}

        {!native && draft.mode === "custom" && <>
          <div style={styles.field}>
            <label htmlFor="translation-custom-protocol">协议</label>
            <select
              id="translation-custom-protocol"
              style={styles.input}
              value={draft.protocol}
              onChange={event => updateCustomIdentity({ protocol: event.target.value === "anthropic" ? "anthropic" : "openai" })}
            >
              <option value="openai">OpenAI 兼容</option>
              <option value="anthropic">Anthropic Messages</option>
            </select>
          </div>
          <label style={styles.field}>服务地址
            <input
              style={styles.input}
              type="url"
              placeholder="https://…"
              value={draft.base_url}
              onChange={event => updateCustomIdentity({ base_url: event.target.value })}
            />
          </label>
          <label style={styles.field}>模型名称
            <input
              style={styles.input}
              list="translation-custom-models"
              maxLength={160}
              value={draft.model_name}
              onChange={event => updateCustomIdentity({ model_name: event.target.value })}
            />
          </label>
          <datalist id="translation-custom-models">
            {modelSuggestions(draft.protocol, draft.base_url).map(model => <option key={model} value={model} />)}
          </datalist>
          <label style={styles.field}>API Key
            <input
              style={styles.input}
              type="password"
              autoComplete="off"
              value={draft.api_key}
              onChange={event => updateDraft({ ...draft, api_key: event.target.value })}
              placeholder={
                view.translation?.mode === "custom" &&
                view.translation.custom?.has_key &&
                view.translation.custom.base_url === draft.base_url.trim() &&
                view.translation.custom.protocol === draft.protocol
                  ? "留空则保留已保存的密钥"
                  : ""
              }
            />
          </label>
          {renderTuningControls(
            activeCustomCap,
            draft.temperature_mode,
            draft.temperature_text,
            draft.reasoning_effort,
            mode => updateDraft({ ...draft, temperature_mode: mode, temperature_text: mode === "custom" ? (draft.temperature_text || "0") : draft.temperature_text }),
            text => updateDraft({ ...draft, temperature_text: text }),
            value => updateDraft({ ...draft, reasoning_effort: value }),
            false,
          )}
          <p style={styles.note}>这条配置只给翻译用，不会替换或影响主对话模型。修改服务地址或协议时须重新填写密钥。</p>
        </>}
      </>}
    </fieldset>}

    {native && view && <button type="button" disabled={!connected || busy || !dirty} onClick={() => void submit()}>保存翻译模型</button>}
    {!native && view && <fieldset style={styles.group} disabled={busy || !connected}>
      <legend>截图「保留版式」与超时</legend>
      {(() => {
        const savedLocalLayout = draft.mode === "local" && draft.layout_receiver === "local"
        const layoutRefuted = savedLocalLayout && localProbeState === "verified" && !localVisionSupported
        const layoutOptionEnabled = draft.mode === "local" && (localVisionSupported || savedLocalLayout)
        const layoutValue = draft.mode === "local" && (localVisionSupported || savedLocalLayout) ? draft.layout_receiver : "vision"
        return <>
          <div style={styles.field}>
            <label htmlFor="translation-layout-receiver">「保留版式」接收方</label>
            <select
              id="translation-layout-receiver"
              style={styles.input}
              value={layoutValue}
              onChange={event => updateDraft({ ...draft, layout_receiver: event.target.value === "local" ? "local" : "vision" })}
            >
              <option value="vision">
                使用已配置的看图模型{visionLabel ? `（${visionLabel}）` : "（当前未启用）"}
              </option>
              <option value="local" disabled={!layoutOptionEnabled}>
                使用当前本地多模态模型
                {draft.mode === "local" && draft.model_name.trim()
                  ? `（${draft.model_name.trim()}${layoutRefuted ? "，当前服务不支持图像" : savedLocalLayout && localProbeState === "probing" ? "，核验中…" : savedLocalLayout && localProbeState === "unreachable" ? "，暂未核验" : ""}）`
                  : "（需先选择支持图像的本地模型）"}
              </option>
            </select>
          </div>
          <p style={styles.note} role={layoutRefuted ? "alert" : undefined}>
            {layoutRefuted
              ? `已保存由本地模型（${draft.model_name.trim()}）处理截图「保留版式」，但当前本地服务证实其不支持图像输入；保留版式将拒绝发送图片，请改回看图模型或更换多模态模型后保存。`
              : savedLocalLayout && localProbeState === "probing"
                ? `已保存由本地多模态模型（${draft.model_name.trim()}）处理截图「保留版式」，正在核验图像输入能力…`
                : savedLocalLayout && localProbeState === "unreachable"
                  ? `已保存由本地多模态模型（${draft.model_name.trim()}）处理截图「保留版式」（暂未连上本地服务核验；发送前将再次复核，失败时不会静默转给看图模型）。`
                  : draft.mode === "local" && draft.layout_receiver === "local" && localVisionSupported
                    ? `截图「保留版式」将直接发送给当前本地多模态模型（${draft.model_name.trim()}），不依赖「看图与截图」服务；失败时不会静默转给看图模型。`
                    : draft.mode === "local" && !localVisionSupported
                      ? "当前本地模型不支持图像输入，无法设为「保留版式」接收方；保留版式将继续使用「看图与截图」配置的看图模型，失败时不会静默切换。"
                      : "截图「保留版式」将把选区图片发给「看图与截图」配置的看图模型；失败时不会静默转给其他模型。"}
          </p>
        </>
      })()}

      <label style={styles.field}>截图翻译超时（秒）
        <input
          style={styles.input}
          type="number"
          min={LAYOUT_TIMEOUT_MIN_SEC}
          max={LAYOUT_TIMEOUT_MAX_SEC}
          step={5}
          value={draft.layout_timeout_sec}
          onChange={event => updateDraft({ ...draft, layout_timeout_sec: event.target.value })}
          placeholder={`沿用看图设置（${inheritedVisionTimeoutSec} 秒）`}
        />
      </label>
      {draft.layout_timeout_sec.trim() !== "" && (
        <div style={styles.buttonRow}>
          <button type="button" onClick={() => updateDraft({ ...draft, layout_timeout_sec: "" })}>
            恢复沿用看图超时
          </button>
        </div>
      )}
      <p style={styles.note}>
        {draft.layout_timeout_sec.trim() !== ""
          ? `实际生效：${effectiveTimeoutSec} 秒（仅作用于 Mini 截图「保留版式」读图，包括本地多模态；不影响「看图与截图」通用超时 ${inheritedVisionTimeoutSec} 秒）。`
          : `实际生效：${inheritedVisionTimeoutSec} 秒（当前沿用「看图与截图」通用超时；输入 ${LAYOUT_TIMEOUT_MIN_SEC}–${LAYOUT_TIMEOUT_MAX_SEC} 秒并保存后两处可独立修改）。`}
      </p>
      <button type="button" disabled={!dirty} onClick={() => void submit()}>保存翻译模型</button>
    </fieldset>}
  </div>
}

const styles: Record<string, CSSProperties> = {
  root: { minWidth: 0, fontSize: 13 },
  group: { margin: "12px 0", padding: 10, minWidth: 0, border: `1px solid ${tokens.border}`, borderRadius: 8 },
  field: { display: "grid", gap: 5, marginBottom: 8, fontSize: 12 },
  input: { width: "100%", minWidth: 0, boxSizing: "border-box", padding: 6, border: `1px solid ${tokens.borderStrong}`, borderRadius: 5, background: tokens.bgElevated, color: tokens.text },
  note: { margin: "6px 0", color: tokens.textMuted, overflowWrap: "anywhere" },
  noticeBox: { margin: "8px 0", padding: 8, border: `1px solid ${tokens.borderStrong}`, borderRadius: 6, background: tokens.bgElevated },
  buttonRow: { display: "flex", flexWrap: "wrap", gap: 8, margin: "6px 0" },
}
