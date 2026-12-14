import type { VoiceExternalState } from "../types"

export type ExternalLimitNote = "deepseek-docs" | "openai-file-cap" | "unprobed-local-default"
export type ExternalCapReason = "duration" | "bytes" | "both"

const LIMIT_COPY: Record<ExternalLimitNote, string> = {
  "deepseek-docs": "DeepSeek 官方上限是 120 秒和 8 MiB。到点后转写已录的这一段。",
  "openai-file-cap": "OpenAI 文档写的是文件最大 25 MB，没有写统一时长。这不是对账号的探测。",
  "unprobed-local-default": "这是本机停止线，不是探测到的服务商上限。32 MiB 是本程序能留下的最大一段，不是对方的无限容量。",
}

export function externalLimitCopy(note: ExternalLimitNote): string {
  return LIMIT_COPY[note]
}

/** Older Companions expose the public destination but no credential-bound identity. */
export function externalRecordingTarget(state?: VoiceExternalState): string | undefined {
  if (!state?.keyConfigured || !state.normalizedUrl || state.targetIdentity === null) return
  return state.targetIdentity ?? JSON.stringify([state.style, state.normalizedUrl, state.model])
}

export function externalPrivacyCopy(): string {
  return "停止录音后，这段聊天音频会发到你填写的转写地址。cmspark 不保留音频。密钥只保存在这台电脑的 Companion 配置文件里，权限与现有聊天密钥相同，不是系统钥匙串。"
}

export function externalKeySaveCopy(): string {
  return "保存不会连接服务器，也不能证明该地址支持转写。"
}

export function externalRefineCopy(): string {
  return "打开后，转写文字还会发给聊天模型。音频不会因此再发一次。"
}

export function externalCancelCopy(sent: boolean): string {
  return sent ? "已停止等待。音频可能已经到达你填写的服务器。" : "已取消，没有发送音频。"
}

/** Banner from the end of an external recording until the service answers or the user stops waiting. */
export function externalWaitingCopy(): string {
  return "已停止录音，正在把这段音频发到你填写的转写地址…"
}

/** Mic title, live status and accessible name during that wait: the next click stops waiting. */
export const EXTERNAL_WAITING_CANCEL_HINT = "等待外部转写，点击取消"

/** Settings checkbox and the chat start path share this storage key. */
export const EXTERNAL_PRIVACY_ACK_STORAGE_KEY = "voice_privacy_ack_external_v1"

export const EXTERNAL_PRIVACY_ACK_REQUIRED_COPY =
  "外部转写尚未授权。请在设置里确认这段聊天音频会发到你填写的地址。"

/** Missing storage, a read error, or any value other than true means not granted. */
export function readStoredExternalPrivacyAck(): Promise<boolean> {
  try {
    const storage = typeof chrome !== "undefined" ? chrome.storage?.local : undefined
    if (!storage || typeof storage.get !== "function") return Promise.resolve(false)
    return new Promise((resolve) => {
      try {
        storage.get(EXTERNAL_PRIVACY_ACK_STORAGE_KEY, (result) => {
          try {
            if (chrome.runtime?.lastError) {
              resolve(false)
              return
            }
          } catch {
            resolve(false)
            return
          }
          const stored = result && typeof result === "object"
            ? (result as Record<string, unknown>)[EXTERNAL_PRIVACY_ACK_STORAGE_KEY]
            : undefined
          resolve(stored === true)
        })
      } catch {
        resolve(false)
      }
    })
  } catch {
    return Promise.resolve(false)
  }
}

export function writeStoredExternalPrivacyAck(ack: boolean): void {
  try {
    const storage = typeof chrome !== "undefined" ? chrome.storage?.local : undefined
    if (!storage || typeof storage.set !== "function") return
    storage.set({ [EXTERNAL_PRIVACY_ACK_STORAGE_KEY]: ack === true })
  } catch {
    /* a settings harness without storage must not throw */
  }
}

/** External cancel and a missing grant must not fall through to a generic speech error. */
export function externalEngineErrorAction(code: string):
  | { type: "EXTERNAL_CANCEL"; message: string }
  | { type: "ENGINE_ERROR"; code: "need_privacy_ack"; message: string }
  | null {
  if (code === "aborted" || code === "external_cancel_sent") {
    return { type: "EXTERNAL_CANCEL", message: externalCancelCopy(code === "external_cancel_sent") }
  }
  if (code === "need_privacy_ack") {
    return { type: "ENGINE_ERROR", code: "need_privacy_ack", message: EXTERNAL_PRIVACY_ACK_REQUIRED_COPY }
  }
  return null
}

export function externalCapCopy(reason: ExternalCapReason): string {
  const lines: string[] = []
  if (reason === "duration" || reason === "both") lines.push("已到录音时长上限。")
  if (reason === "bytes" || reason === "both") lines.push("已到文件大小上限。")
  lines.push("正在转写已录的这一段。")
  return lines.join("")
}

function pcmCapForDuration(ms: number): number {
  return Math.floor((ms * 16_000) / 1000) * 2
}

function pcmCapForBytes(maxBytes: number): number {
  const room = Math.max(0, maxBytes - 44)
  return room - (room % 2)
}

/** Visible stop copy for one candidate chunk. Reaching a cap counts; both lines show together. */
export function externalStopNotice(args: {
  committedWavBytes: number
  candidatePcmBytes: number
  maxDurationMs: number | null
  maxBytes: number
}): string {
  const committed = Math.max(0, args.committedWavBytes - 44)
  const aligned = committed - (committed % 2)
  const candidate = Math.max(0, args.candidatePcmBytes - (args.candidatePcmBytes % 2))
  const next = aligned + candidate
  const durationPcm = args.maxDurationMs == null ? null : pcmCapForDuration(args.maxDurationMs)
  const bytePcm = pcmCapForBytes(args.maxBytes)
  const hit = (cap: number | null) => cap != null && candidate > 0 && next >= cap
  const duration = hit(durationPcm)
  const bytes = hit(bytePcm)
  if (duration && bytes) return externalCapCopy("both")
  if (duration) return externalCapCopy("duration")
  if (bytes) return externalCapCopy("bytes")
  if (durationPcm != null && (bytePcm <= 0 || durationPcm <= bytePcm)) return externalCapCopy("duration")
  return externalCapCopy("bytes")
}

export function externalLanguageTag(lang: string): string {
  const primary = lang.trim().toLowerCase().split("-")[0] ?? ""
  return primary || "zh"
}

export function externalShouldRefine(enabled: boolean, text: string): boolean {
  return enabled === true && text.trim() !== ""
}

export function externalRecordCap(
  maxDurationMs: number | null | undefined,
  maxBytes: number | undefined,
): { ms: number; reason: ExternalCapReason } {
  const bytes = typeof maxBytes === "number" && maxBytes > 44 ? maxBytes : 8_388_608
  const fromBytes = Math.max(1_000, Math.floor((bytes - 44) / 32))
  if (typeof maxDurationMs === "number" && maxDurationMs > 0 && maxDurationMs <= fromBytes) {
    return { ms: maxDurationMs, reason: "duration" }
  }
  return { ms: fromBytes, reason: "bytes" }
}
