/** A settings save receipt proves success only when its target fields match the submission. */
export const VOICE_SAVE_RECEIPT_MISMATCH = "保存结果不一致，草稿已保留，请核对后重试。"

export type VoicePrefsDraft = Partial<Record<
  | "autoFallbackToBrowser"
  | "modelPrewarm"
  | "postprocessFillers"
  | "postprocessLowercase"
  | "postprocessStripPunct",
  boolean
>>

export type VoicePrefsSaveTarget = {
  prefs: VoicePrefsDraft
  /** The exact endpoint sent on the wire; null means it was not submitted. */
  modelDownloadEndpoint: string | null
}

export type ExternalSaveTarget = {
  style: "deepseek" | "openai"
  baseUrl: string
  model: string
  keyConfigured: boolean
}

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" ? value as Record<string, unknown> : null
}

export function engineSaveReceiptMatches(message: unknown, engine: string): boolean {
  return record(message)?.sttEngine === engine
}

export function voicePrefsSaveReceiptMatches(message: unknown, target: VoicePrefsSaveTarget): boolean {
  const state = record(message)
  if (!state) return false
  for (const key of Object.keys(target.prefs) as Array<keyof VoicePrefsDraft>) {
    if (state[key] !== target.prefs[key]) return false
  }
  if (target.modelDownloadEndpoint === null) return true
  // Companion stores and echoes only the https URL origin (whisper-download.ts).
  // Compare with the same normalization so https://hf-mirror.com/ is a valid
  // receipt for itself, while an invalid value still fails through the error path.
  return normalizeEndpoint(state.modelDownloadEndpoint) === normalizeEndpoint(target.modelDownloadEndpoint)
}

function normalizeEndpoint(value: unknown): string | null {
  if (typeof value !== "string") return null
  const trimmed = value.trim()
  if (!trimmed) return ""
  try {
    const url = new URL(trimmed)
    return url.protocol === "https:" ? url.origin : trimmed
  } catch {
    return trimmed
  }
}

export function externalSaveReceiptMatches(message: unknown, target: ExternalSaveTarget): boolean {
  const external = record(record(message)?.external)
  return external?.style === target.style &&
    external.baseUrl === target.baseUrl &&
    external.model === target.model &&
    external.keyConfigured === target.keyConfigured
}
