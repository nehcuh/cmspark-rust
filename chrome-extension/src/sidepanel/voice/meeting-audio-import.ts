/**
 * Mtg2: client-side audio file → 16k mono WAV segments.
 * Not auto-diarize. System audio mix is still parking-lot (see SoT).
 */

import {
  LOCAL_STT_CHANNELS,
  LOCAL_STT_MAX_CHUNK_RAW_BYTES,
  LOCAL_STT_MAX_RECORD_MS,
  LOCAL_STT_SAMPLE_RATE,
} from "./local-stt-detect"
import {
  MEETING_AUDIO_IMPORT_MAX_DURATION_SEC,
  MEETING_AUDIO_IMPORT_MAX_FILE_BYTES,
} from "./meeting-caps"
import {
  float32ToS16lePcm,
  resampleFloat32Mono,
  splitIntoChunks,
  wrapPcmS16leAsWav,
} from "./pcm-encode"

/** Re-export import caps (P2 long meeting) for callers/tests. */
export { MEETING_AUDIO_IMPORT_MAX_FILE_BYTES, MEETING_AUDIO_IMPORT_MAX_DURATION_SEC }

/** Per-segment wall for Path B STT (matches classic max). */
export const MEETING_AUDIO_SEGMENT_MS = LOCAL_STT_MAX_RECORD_MS

export type AudioSegmentWav = {
  index: number
  wav: Uint8Array
  t0Sec: number
  t1Sec: number
}

/**
 * Decode browser File/Blob via Web Audio, resample mono 16k, slice into ≤45s WAV segments.
 */
export async function fileToWavSegments(
  file: Blob,
  opts: {
    maxFileBytes?: number
    segmentMs?: number
    keepShortTail?: boolean
    encodeOnDemand?: boolean
    /** Inject AudioContext for tests */
    audioContextFactory?: () => AudioContext
  } = {},
): Promise<
  | { ok: true; segments: AudioSegmentWav[]; durationSec: number }
  | { ok: false; code: string; message: string }
> {
  const maxBytes = opts.maxFileBytes ?? MEETING_AUDIO_IMPORT_MAX_FILE_BYTES
  if (typeof file.size === "number" && file.size > maxBytes) {
    return {
      ok: false,
      code: "too_large",
      message: `音频文件过大（>${Math.round(maxBytes / (1024 * 1024))}MB）`,
    }
  }
  if (file.size === 0) {
    return { ok: false, code: "empty", message: "空文件" }
  }

  let ab: ArrayBuffer
  try {
    ab = await file.arrayBuffer()
  } catch {
    return { ok: false, code: "read_failed", message: "无法读取文件" }
  }

  const Ctx =
    opts.audioContextFactory ||
    (() => {
      const AC =
        (globalThis as any).AudioContext || (globalThis as any).webkitAudioContext
      if (typeof AC !== "function") {
        throw new Error("no_audio_context")
      }
      return new AC({ sampleRate: LOCAL_STT_SAMPLE_RATE }) as AudioContext
    })

  let ctx: AudioContext
  try {
    ctx = Ctx()
  } catch {
    return {
      ok: false,
      code: "no_audio_context",
      message: "当前环境无法解码音频（需要 Web Audio）",
    }
  }

  let decoded: AudioBuffer
  try {
    decoded = await ctx.decodeAudioData(ab)
  } catch {
    try {
      await ctx.close()
    } catch {
      /* */
    }
    return {
      ok: false,
      code: "decode_failed",
      message: "无法解码音频（请用常见格式：WAV / MP3 / M4A / OGG）",
    }
  }

  try {
    await ctx.close()
  } catch {
    /* */
  }

  const durationSec = decoded.duration
  if (!(durationSec > 0) || !Number.isFinite(durationSec)) {
    return { ok: false, code: "empty", message: "音频时长无效" }
  }
  // P2: align with live meeting hard cap (3h)
  const maxDur = MEETING_AUDIO_IMPORT_MAX_DURATION_SEC
  if (durationSec > maxDur) {
    return {
      ok: false,
      code: "too_long",
      message: `音频超过 ${Math.round(maxDur / 60)} 分钟上限，请先裁剪`,
    }
  }

  // Mixdown to mono float
  const n = decoded.length
  const ch = decoded.numberOfChannels
  const mono = ch === 1 ? decoded.getChannelData(0) : new Float32Array(n)
  if (ch > 1) {
    for (let c = 0; c < ch; c++) {
      const data = decoded.getChannelData(c)
      for (let i = 0; i < n; i++) {
        mono[i] += data[i] / ch
      }
    }
  }
  const resampled = decoded.sampleRate === LOCAL_STT_SAMPLE_RATE ? mono
    : resampleFloat32Mono(mono, decoded.sampleRate, LOCAL_STT_SAMPLE_RATE)
  const segmentMs = opts.segmentMs ?? MEETING_AUDIO_SEGMENT_MS
  const samplesPerSeg = Math.max(
    1,
    Math.floor((LOCAL_STT_SAMPLE_RATE * segmentMs) / 1000),
  )

  const segments: AudioSegmentWav[] = []
  let index = 0
  for (let off = 0; off < resampled.length;) {
    const remaining = resampled.length - off
    const tail = remaining - samplesPerSeg
    // For local inference, share a very short final remainder between two windows.
    // Both sides retain speech context and the last sample is always submitted.
    const count = !opts.keepShortTail && tail > 0 && tail < LOCAL_STT_SAMPLE_RATE * 0.2
      ? Math.ceil(remaining / 2) : Math.min(samplesPerSeg, remaining)
    const end = off + count
    const slice = resampled.subarray(off, end)
    const t0Sec = off / LOCAL_STT_SAMPLE_RATE
    const t1Sec = end / LOCAL_STT_SAMPLE_RATE
    const encode = () => wrapPcmS16leAsWav(float32ToS16lePcm(slice), LOCAL_STT_SAMPLE_RATE, LOCAL_STT_CHANNELS)
    segments.push(opts.encodeOnDemand
      ? { index, get wav() { return encode() }, t0Sec, t1Sec }
      : { index, wav: encode(), t0Sec, t1Sec })
    index += 1
    off = end
  }

  if (segments.length === 0) {
    return { ok: false, code: "empty", message: "无有效音频段" }
  }

  return { ok: true, segments, durationSec }
}

/** uint8 → base64 (Side Panel safe). */
export function uint8ToBase64(data: Uint8Array): string {
  const chunkSize = 0x8000
  let binary = ""
  for (let i = 0; i < data.length; i += chunkSize) {
    const slice = data.subarray(i, Math.min(i + chunkSize, data.length))
    binary += String.fromCharCode.apply(null, Array.from(slice) as number[])
  }
  if (typeof btoa === "function") return btoa(binary)
  throw new Error("btoa unavailable")
}

export type SttSend = (msg: Record<string, unknown>) => void
export type SttOnMessage = (handler: (msg: any) => void) => () => void

/** Large-model inference follows the live adapter's five-minute budget. */
export function meetingAudioSttTimeoutMs(modelId: string): number {
  return modelId === "large-v3-turbo" ? 305_000 : 120_000
}

/**
 * One-shot voice.stt.* for a prebuilt WAV (upload path). Serial max-1 sessions.
 */
export function transcribeWavViaStt(opts: {
  wav: Uint8Array
  sessionId: string
  modelId: string
  send: SttSend
  onMessage: SttOnMessage
  lang?: string
  maxMs?: number
  timeoutMs?: number
  signal?: AbortSignal
  desktop?: { totalFrames: number; endFrame: number }
}): Promise<{ ok: true; text: string } | { ok: false; code: string }> {
  const {
    wav,
    sessionId,
    modelId,
    send,
    onMessage,
    lang = "zh",
    maxMs = MEETING_AUDIO_SEGMENT_MS,
    timeoutMs = meetingAudioSttTimeoutMs(modelId),
  } = opts

  return new Promise((resolve) => {
    let settled = false
    let started = false
    let unsub = () => {}
    const finish = (r: { ok: true; text: string } | { ok: false; code: string }) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      opts.signal?.removeEventListener("abort", onAbort)
      try {
        unsub()
      } catch {
        /* */
      }
      resolve(r)
    }

    const cancel = (code: string) => {
      if (settled) return
      finish({ ok: false, code })
      if (started) {
        try { send({ type: "voice.stt.abort", v: 1, sessionId }) } catch { /* disconnected */ }
      }
    }
    const onAbort = () => cancel("aborted")
    const timer = setTimeout(() => cancel("timeout"), timeoutMs)
    unsub = onMessage((msg) => {
      if (!msg || typeof msg.type !== "string") return
      if (msg.sessionId !== sessionId) return
      if (msg.type === "voice.stt.result") {
        if (opts.desktop && (msg.desktop_committed_frames !== opts.desktop.endFrame ||
            msg.desktop_complete !== (opts.desktop.endFrame === opts.desktop.totalFrames) || typeof msg.text !== "string")) {
          cancel("stale_capture")
          return
        }
        finish({ ok: true, text: typeof msg.text === "string" ? msg.text : "" })
        return
      }
      if (msg.type === "voice.stt.error") {
        finish({
          ok: false,
          code: typeof msg.code === "string" && msg.code ? msg.code : "stt_error",
        })
        return
      }
    })

    opts.signal?.addEventListener("abort", onAbort, { once: true })
    if (opts.signal?.aborted) { onAbort(); return }

    try {
      started = true
      send({
        type: "voice.stt.start",
        v: 1,
        purpose: "meeting-import",
        ...(opts.desktop ? { desktop_file_frames: opts.desktop.totalFrames, privacy_ack_v1: true } : {}),
        sessionId,
        modelId,
        format: "wav",
        sampleRate: LOCAL_STT_SAMPLE_RATE,
        channels: LOCAL_STT_CHANNELS,
        lang,
        maxMs,
        privacy_ack_v2: true,
      })
      const chunks = splitIntoChunks(wav, LOCAL_STT_MAX_CHUNK_RAW_BYTES)
      for (let seq = 0; !settled && seq < chunks.length; seq++) {
        send({
          type: "voice.stt.chunk",
          v: 1,
          sessionId,
          seq,
          data: uint8ToBase64(chunks[seq]!),
        })
      }
      if (!settled) send({
        type: "voice.stt.end",
        v: 1,
        sessionId,
        totalSeq: chunks.length,
      })
    } catch {
      cancel("send_failed")
    }
  })
}
