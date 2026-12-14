import type { LLMConfig, SecurityAuditEntry } from "../types"
import type { ImmediateSave } from "../store/agentStore"

export const SETTINGS_SAVE_TIMEOUT_MS = 15000

/**
 * Checks whether every field in an immediate-save config patch is now reflected
 * in the authoritative Companion config snapshot.
 */
export function immediatePatchApplied(config: any, patch: any): boolean {
  if (!patch || typeof patch !== "object") return false
  return Object.keys(patch).every((key) => {
    const want = patch[key]
    const got = config?.[key]
    if (want && typeof want === "object" && !Array.isArray(want)) return immediatePatchApplied(got, want)
    return JSON.stringify(got) === JSON.stringify(want)
  })
}

export function isImmediateSaveInFlight(save: ImmediateSave | null | undefined): boolean {
  return save?.status === "sending" || save?.status === "accepted"
}

export interface WatchdogTimerHost {
  setTimeout: (fn: () => void, ms: number) => any
  clearTimeout: (handle: any) => void
}

/**
 * Schedules a bounded watchdog timer for any pending settings save receipt.
 * Uses `window` when available (browser & VM test harness) and falls back to `globalThis`.
 */
export function scheduleSaveWatchdog(
  onTimeout: () => void,
  timeoutMs: number = SETTINGS_SAVE_TIMEOUT_MS,
  host?: WatchdogTimerHost,
): () => void {
  const timerHost: WatchdogTimerHost =
    host ?? (typeof window !== "undefined" && typeof window.setTimeout === "function" ? window : globalThis)
  const handle = timerHost.setTimeout(onTimeout, timeoutMs)
  return () => timerHost.clearTimeout(handle)
}

export interface SubmitImmediateSaveParams {
  connectionState: string
  configRevision: string | null
  settingsSavePendingPatch?: Record<string, unknown> | null
  immediateSave: ImmediateSave | null | undefined
  patch: Partial<LLMConfig>
  audit?: SecurityAuditEntry | null
  confirmationPhrase?: string
  dispatch: (action: any) => void
  onNotice: (message: string | null) => void
  sendMessage?: (msg: any, cb: (response?: { ok?: boolean; error?: string }) => void) => void
  getLastError?: () => string | undefined
  makeId?: () => string
}

/**
 * Authoritative immediate-save submission helper shared by `SettingsSlideout`
 * and `CodingAgentPanel`. Guarantees consistent pre-flight checks, transport
 * admission handling, and `SETTINGS_SAVE_UNKNOWN` fallback.
 */
export function submitImmediateConfigSave(params: SubmitImmediateSaveParams): string | null {
  if (params.connectionState !== "connected" || !params.configRevision) {
    params.onNotice("尚未连接到 Companion，这次设置没有发送")
    return null
  }
  const pendingPatch = params.settingsSavePendingPatch
  if (
    (pendingPatch && Object.keys(params.patch).some((key) => Object.hasOwn(pendingPatch, key))) ||
    isImmediateSaveInFlight(params.immediateSave)
  ) {
    params.onNotice("上一次设置还在等待确认")
    return null
  }
  params.onNotice(null)
  const id = params.makeId ? params.makeId() : `settings-save:${crypto.randomUUID()}`
  const revision = params.configRevision
  params.dispatch({
    type: "BEGIN_IMMEDIATE_SAVE",
    id,
    revision,
    patch: params.patch,
    audit: params.audit ?? null,
  })
  const send =
    params.sendMessage ??
    ((msg: any, cb: (response?: { ok?: boolean; error?: string }) => void) =>
      chrome.runtime.sendMessage(msg, cb))
  const getLastError = params.getLastError ?? (() => chrome.runtime.lastError?.message)
  send(
    {
      type: "config.set",
      id,
      config_revision: revision,
      config: params.patch,
      ...(params.confirmationPhrase ? { confirmation_phrase: params.confirmationPhrase } : {}),
    },
    (response?: { ok?: boolean; error?: string }) => {
      const channel = getLastError()
      if (channel || response?.ok !== true) {
        if (channel || response?.ok === false) {
          params.dispatch({
            type: "SETTINGS_SAVE_UNKNOWN",
            id,
            error: channel || response?.error || "这次设置没有发出",
          })
        }
        return
      }
      params.dispatch({ type: "IMMEDIATE_SAVE_ACCEPTED", id })
    },
  )
  return id
}
