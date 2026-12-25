/**
 * Path B — local STT adapter (gUM → WAV/PCM chunks → voice.stt.* WS).
 * classic: one shot ≤45s then onEnd.
 * continuous (D1c): serial segments ≤45s until hard cap or user stop.
 * continuous + streamPartial (M2): PCM stream + partial_request progressive hypothesis.
 */

import {
  LOCAL_STT_CHANNELS,
  LOCAL_STT_MAX_CHUNK_RAW_BYTES,
  LOCAL_STT_MAX_RECORD_MS,
  LOCAL_STT_NEAR_REALTIME_SEGMENT_MS,
  LOCAL_STT_SAMPLE_RATE,
} from "./local-stt-detect"
import { splitIntoChunks } from "./pcm-encode"
import {
  startCapture as defaultStartCapture,
  type CaptureHandle,
  type StartCaptureOpts,
} from "./audio-capture"
import {
  startPcmStreamCapture as defaultStartPcmStreamCapture,
  type PcmStreamCaptureOpts,
  type PcmStreamHandle,
} from "./pcm-stream-capture"
import {
  nextPartialPollMs,
  STREAM_PARTIAL_POLL_DEFAULT_MS,
} from "./stream-partial-poll"
import type {
  SpeechAdapter,
  SpeechAdapterHandlers,
  SpeechAdapterStartArg,
} from "./web-speech-adapter"
import {
  VOICE_CONTINUOUS_HARD_CAP_MS,
  VOICE_DEFAULT_LANG,
  type VoiceDictationMode,
} from "./detect"
import { readStoredExternalPrivacyAck } from "./external-asr-ui"
import { classifyMicrophoneOpenError } from "./microphone-device"

export type LocalSttSend = (msg: Record<string, unknown>) => void

/** Subscribe to inbound companion messages; returns unsubscribe. */
export type LocalSttOnMessage = (handler: (msg: any) => void) => () => void

export type LocalSttAdapterDeps = {
  send: LocalSttSend
  onMessage: LocalSttOnMessage
  /**
   * Whisper model id. #259: optional for engineKind "system" (Windows SAPI
   * sessions carry no whisper model on the wire).
   */
  modelId?: string
  /** #259: "system" stamps voice.stt.start engine:"system" (per-session SAPI). */
  engineKind?: "local" | "system" | "external"
  startCapture?: (opts?: StartCaptureOpts) => Promise<CaptureHandle>
  startPcmStreamCapture?: (opts: PcmStreamCaptureOpts) => Promise<PcmStreamHandle>
  /**
   * Wall timeout waiting for voice.stt.result/error after end().
   * Companion infer cap is 90s; default a hair over that so a live infer can finish.
   */
  pendingTimeoutMs?: number
  /**
   * After user stop(), do not wait the full pendingTimeoutMs — Companion restart
   * mid-window used to leave meeting "正在听" forever because stop() while
   * waiting was a no-op until the missing ACK.
   */
  stopGraceMs?: number
  /**
   * Latest external grant. Defaults to chrome.storage. A missing or false
   * value must be read again before capture and before any voice.stt send.
   */
  readExternalPrivacyAck?: () => Promise<boolean> | boolean
}

/** Client wait for companion infer ACK (server STT_INFER_MAX_MS = 90s). */
export const LOCAL_STT_PENDING_TIMEOUT_MS = 95_000

/** After user stop, give the in-flight window this long then end anyway. */
export const LOCAL_STT_STOP_GRACE_MS = 12_000

/**
 * Soft-continue only for failures after end() when companion has dropBound.
 * NEVER soft-continue session_busy / resource_conflict / oom / binary_broken
 * without reclaiming the slot (adversary B F1/F2 + dual-review: binary_broken is sticky).
 */
export function isSoftSttSegmentError(code: string): boolean {
  const c = (code || "").toLowerCase()
  return (
    c === "infer_failed" ||
    c === "empty_result" ||
    c === "infer_timeout" ||
    c === "partial_skipped"
  )
}

/** Hard stop — do not keep mic open. */
export function isHardSttSegmentError(code: string): boolean {
  const c = (code || "").toLowerCase()
  return (
    c === "oom" ||
    c === "binary_broken" ||
    c === "model_missing" ||
    c === "binary_missing" ||
    c === "hash_fail" ||
    c === "engine_not_local" ||
    c === "need_privacy_ack" ||
    c === "origin_denied" ||
    c === "peer_mismatch"
  )
}

/** uint8 → base64 without Node Buffer (Side Panel / tests). */
export function uint8ToBase64(data: Uint8Array): string {
  const chunkSize = 0x8000
  let binary = ""
  for (let i = 0; i < data.length; i += chunkSize) {
    const slice = data.subarray(i, Math.min(i + chunkSize, data.length))
    binary += String.fromCharCode.apply(null, Array.from(slice) as number[])
  }
  if (typeof btoa === "function") {
    return btoa(binary)
  }
  const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
  let out = ""
  for (let i = 0; i < data.length; i += 3) {
    const a = data[i]
    const b = i + 1 < data.length ? data[i + 1] : 0
    const c = i + 2 < data.length ? data[i + 2] : 0
    const triple = (a << 16) | (b << 8) | c
    out += alphabet[(triple >> 18) & 63]
    out += alphabet[(triple >> 12) & 63]
    out += i + 1 < data.length ? alphabet[(triple >> 6) & 63] : "="
    out += i + 2 < data.length ? alphabet[triple & 63] : "="
  }
  return out
}

type PendingWait = {
  sessionId: string
  resolve: (
    r: { ok: true; text: string; postprocessed?: boolean } | { ok: false; code: string },
  ) => void
}

export function createLocalSttAdapter(
  handlers: SpeechAdapterHandlers,
  deps: LocalSttAdapterDeps,
): SpeechAdapter {
  let dead = false
  let capture: CaptureHandle | null = null
  let sessionId: string | null = null
  let externalTarget: Exclude<SpeechAdapterStartArg, string>["externalTarget"]
  let modelId = deps.modelId ?? ""
  let unsub: (() => void) | null = null
  let phase: "idle" | "recording" | "uploading" | "waiting" = "idle"
  let aborted = false
  let wantListening = false
  let mode: VoiceDictationMode = "classic"
  let parentSessionId = ""
  let lang = VOICE_DEFAULT_LANG
  let hardCapMs = VOICE_CONTINUOUS_HARD_CAP_MS
  /** Optional per-segment window override (tests); clamped to LOCAL_STT_MAX_RECORD_MS. */
  let segmentCapMs = LOCAL_STT_MAX_RECORD_MS
  let streamPartial = false
  let wallStart = 0
  let segmentIndex = 0
  let pending: PendingWait | null = null
  let pendingTimer: ReturnType<typeof setTimeout> | null = null
  let loopGen = 0
  /** Continuous: resolve when current segment should stop recording. */
  let segmentStopTrigger: (() => void) | null = null
  let segmentTimer: ReturnType<typeof setTimeout> | null = null
  let partialTimer: ReturnType<typeof setTimeout> | null = null
  let pcmStream: PcmStreamHandle | null = null
  let streamSeq = 0
  let streamStable = ""
  let streamPrevHypothesis = ""
  /** Adaptive partial poll (ms); paced by last hypothesis infer time. */
  let partialPollMs = STREAM_PARTIAL_POLL_DEFAULT_MS
  /**
   * N3: soft stop requested while awaiting gUM / before window wait is armed.
   * Checked after each await so we never run a full unintended window.
   */
  let pendingSoftStop = false
  /** Consecutive soft segment failures — hard stop after threshold (adversary B F2). */
  let softFailStreak = 0
  /** Classic: first stop() already started the stop→upload chain; repeat stops are ignored. */
  let stopChainInFlight = false
  const SOFT_FAIL_MAX = 3
  const beginCapture = deps.startCapture ?? defaultStartCapture
  const beginPcmStream = deps.startPcmStreamCapture ?? defaultStartPcmStreamCapture
  const pendingTimeoutMs = deps.pendingTimeoutMs ?? LOCAL_STT_PENDING_TIMEOUT_MS
  const stopGraceMs = deps.stopGraceMs ?? LOCAL_STT_STOP_GRACE_MS

  const clearSegmentTimer = () => {
    if (segmentTimer) {
      clearTimeout(segmentTimer)
      segmentTimer = null
    }
  }

  const clearPartialTimer = () => {
    if (partialTimer) {
      clearTimeout(partialTimer)
      partialTimer = null
    }
  }

  let pendingDeadlineAt = 0

  const clearPendingTimer = () => {
    if (pendingTimer) {
      clearTimeout(pendingTimer)
      pendingTimer = null
    }
    pendingDeadlineAt = 0
  }

  const pendingWaitMs = (preserveOriginalDeadline = false) => {
    const now = Date.now()
    const budget = deps.pendingTimeoutMs ?? (modelId === "large-v3-turbo" ? 305_000 : pendingTimeoutMs)
    if (!preserveOriginalDeadline || pendingDeadlineAt <= 0) {
      pendingDeadlineAt = now + budget
    }
    // Ending an ordinary recording is the normal route to its final, not cancellation.
    // On graceful Stop re-arm, NEVER extend past the original absolute inference deadline
    // (`min(originalDeadline, now + stopGrace)`) so native grant expiry cannot outrace
    // stop-grace settlement and wipe prior finals (`R41-P1-03`).
    if (mode === "classic" || wantListening) {
      return Math.max(1, pendingDeadlineAt - now)
    }
    const targetDeadline = Math.min(pendingDeadlineAt, now + Math.min(stopGraceMs, budget))
    return Math.max(1, targetDeadline - now)
  }

  const armPendingTimer = (sid: string, preserveOriginalDeadline = false) => {
    const savedDeadline = preserveOriginalDeadline ? pendingDeadlineAt : 0
    clearPendingTimer()
    pendingDeadlineAt = savedDeadline
    const ms = pendingWaitMs(preserveOriginalDeadline)
    pendingTimer = setTimeout(() => {
      pendingTimer = null
      if (!pending || pending.sessionId !== sid) return
      const gracefulStopTimeout = !(mode === "classic" || wantListening)
      // ALWAYS abort the timed-out server segment (both during graceful stop AND
      // before continuous rollover to `-s2`) so native `current` never stays locked
      // and causes `stale_capture` on the next window (`R39-P1-04`, `R40-P1-06`).
      try {
        deps.send({ type: "voice.stt.abort", v: 1, sessionId: sid })
      } catch {
        /* */
      }
      // Still listening: surface infer_timeout (soft streak). After user stop:
      // emit `stop_grace_timeout` so callers preserve earlier finals AND surface the
      // incomplete-transcript trailing warning when prior finals already committed (`R42-P1-03`).
      finishPending({
        ok: false,
        code: gracefulStopTimeout ? "stop_grace_timeout" : "infer_timeout",
      })
    }, ms)
  }

  const clearSub = () => {
    if (unsub) {
      try {
        unsub()
      } catch {
        /* */
      }
      unsub = null
    }
  }

  const reset = () => {
    // V1: invalidate every in-flight coroutine gen guard (classic stop chain,
    // continuous loops). Without this a coroutine sleeping in conflict backoff
    // survived reset() and woke as a zombie — uploading with no subscription,
    // pending never settled, phase stuck "waiting" → mic locked for good.
    loopGen += 1
    clearSegmentTimer()
    clearPartialTimer()
    clearPendingTimer()
    const trig = segmentStopTrigger
    segmentStopTrigger = null
    if (pcmStream) {
      try {
        pcmStream.abort()
      } catch {
        /* */
      }
      pcmStream = null
    }
    if (capture) {
      try {
        capture.abort()
      } catch {
        /* */
      }
      capture = null
    }
    clearSub()
    sessionId = null
    phase = "idle"
    externalTarget = undefined
    aborted = false
    wantListening = false
    mode = "classic"
    streamPartial = false
    parentSessionId = ""
    segmentIndex = 0
    pending = null
    streamSeq = 0
    streamStable = ""
    streamPrevHypothesis = ""
    partialPollMs = STREAM_PARTIAL_POLL_DEFAULT_MS
    pendingSoftStop = false
    softFailStreak = 0
    stopChainInFlight = false
    if (trig) {
      try {
        trig()
      } catch {
        /* */
      }
    }
  }

  const finishPending = (
    r: { ok: true; text: string; postprocessed?: boolean } | { ok: false; code: string },
  ) => {
    clearPendingTimer()
    const p = pending
    pending = null
    p?.resolve(r)
  }

  const onWs = (msg: any) => {
    if (dead || !msg || typeof msg.type !== "string") return
    const sid = typeof msg.sessionId === "string" ? msg.sessionId : ""
    if (!sessionId || sid !== sessionId) return

    if (msg.type === "voice.stt.partial") {
      // M2 hypothesis text (status === "hypothesis"); ignore status-only partials
      // N4: drop late partials after window end / while waiting for final
      if (phase !== "recording") return
      if (msg.status === "hypothesis" && typeof msg.text === "string") {
        const hyp = msg.text.trim()
        if (!hyp) return
        // Pace next poll from companion infer wall time (medium models often >1.4s)
        if (typeof msg.ms === "number" && Number.isFinite(msg.ms) && msg.ms > 0) {
          partialPollMs = nextPartialPollMs(msg.ms)
        }
        // F3: interim-only within a window — never commit finalChunk mid-window.
        streamPrevHypothesis = hyp
        const display = hyp.startsWith(streamStable) ? hyp.slice(streamStable.length) : hyp
        handlers.onResult({
          interim: display,
          finalChunk: "",
        })
      }
      return
    }

    if (msg.type === "voice.stt.result") {
      const text = typeof msg.text === "string" ? msg.text : ""
      if (pending && pending.sessionId === sid) {
        finishPending({
          ok: true,
          text,
          ...(msg.postprocessed === true ? { postprocessed: true } : {}),
        })
        return
      }
      if (aborted) {
        handlers.onEnd()
        reset()
        return
      }
      if (text.trim()) {
        handlers.onResult({
          interim: "",
          finalChunk: text,
          ...(msg.postprocessed === true ? { postprocessed: true } : {}),
        })
      }
      handlers.onEnd()
      reset()
      return
    }

    if (msg.type === "voice.stt.error") {
      const code = typeof msg.code === "string" && msg.code ? msg.code : "unknown"
      if (pending && pending.sessionId === sid) {
        finishPending({
          ok: false,
          code: code === "aborted" || aborted ? "aborted" : code,
        })
        return
      }
      if (code === "aborted" || aborted) {
        reset()
        handlers.onError("aborted")
        handlers.onEnd()
        return
      }
      // No pending (e.g. start rejected or mid-stream error before voice.stt.end).
      // Hard errors always retire capture handles synchronously BEFORE invoking UI callbacks (`R38-P0-02`).
      if (isHardSttSegmentError(code) || code === "oom") {
        reset()
        handlers.onError(code)
        handlers.onEnd()
        return
      }
      if (
        mode === "continuous" &&
        wantListening &&
        isSoftSttSegmentError(code)
      ) {
        try {
          deps.send({ type: "voice.stt.abort", v: 1, sessionId: sid })
        } catch {
          /* */
        }
        if (code === "empty_result") {
          softFailStreak = 0
          if (streamPartial) {
            sessionId = null
            const trig = segmentStopTrigger
            segmentStopTrigger = null
            try {
              trig?.()
            } catch {
              /* */
            }
          }
          handlers.onResult({ interim: "", finalChunk: "" })
          return
        }
        softFailStreak += 1
        if (softFailStreak >= SOFT_FAIL_MAX) {
          // Terminal streak reached: retire active capture synchronously so ZERO
          // further PCM chunks can be sent (`R38-P0-02`).
          reset()
          handlers.onError(code)
          handlers.onEnd()
          return
        }
        // Recoverable soft error (both batch AND streaming): invalidate current dead
        // server sessionId so no more PCM chunks go to it, trigger window rollover,
        // and notify UI via non-terminal `onSoftSegmentError` (`R37-P0-02`, `R38-P0-02`).
        if (streamPartial) {
          sessionId = null
          try {
            segmentStopTrigger?.()
          } catch {
            /* */
          }
          segmentStopTrigger = null
        }
        handlers.onSoftSegmentError?.(code)
        if (!streamPartial) {
          handlers.onSegmentContinue?.()
        }
        return
      }
      // Any other error (including mid-stream soft error when `!wantListening`):
      // retire capture synchronously first so UI and adapter stay 100% aligned (`R38-P0-02`).
      reset()
      handlers.onError(code)
      handlers.onEnd()
    }
  }

  const ensureSub = () => {
    if (unsub) return
    unsub = deps.onMessage(onWs)
  }

  const readExternalAck = async (): Promise<boolean> => {
    try {
      const read = deps.readExternalPrivacyAck ?? readStoredExternalPrivacyAck
      return (await read()) === true
    } catch {
      return false
    }
  }

  const uploadAndWait = (
    sid: string,
    wav: Uint8Array,
    maxMs: number,
  ): Promise<{ ok: true; text: string; postprocessed?: boolean } | { ok: false; code: string }> => {
    return new Promise((resolve) => {
      void (async () => {
      try {
      if (!sid || dead || aborted) {
        resolve({ ok: false, code: "aborted" })
        return
      }
      if (deps.engineKind === "external" && !externalTarget?.isCurrent()) {
        resolve({ ok: false, code: "external_configuration_changed" })
        return
      }
      if (deps.engineKind === "external") {
        const granted = await readExternalAck()
        if (dead || aborted || sessionId !== sid) {
          resolve({ ok: false, code: "aborted" })
          return
        }
        if (!granted) {
          resolve({ ok: false, code: "need_privacy_ack" })
          return
        }
      }
      phase = "uploading"
      handlers.onCaptureStopped?.()

      if (wav.length === 0) {
        resolve({ ok: false, code: "empty_result" })
        return
      }

      pending = { sessionId: sid, resolve }
      sessionId = sid
      armPendingTimer(sid)
      sendStart(sid, maxMs)
      if (!pending) return

      const payload = deps.engineKind === "external" && wav.byteLength >= 44 && wav[0] === 0x52 && wav[1] === 0x49 && wav[2] === 0x46 && wav[3] === 0x46
        ? wav.subarray(44)
        : wav
      const chunks = splitIntoChunks(payload, LOCAL_STT_MAX_CHUNK_RAW_BYTES)
      for (let seq = 0; seq < chunks.length; seq++) {
        if (dead || aborted || sessionId !== sid) {
          finishPending({ ok: false, code: "aborted" })
          return
        }
        deps.send({
          type: "voice.stt.chunk",
          v: 1,
          sessionId: sid,
          seq,
          data: uint8ToBase64(chunks[seq]!),
        })
      }

      if (dead || aborted || sessionId !== sid) {
        finishPending({ ok: false, code: "aborted" })
        return
      }
      phase = "waiting"
      deps.send({
        type: "voice.stt.end",
        v: 1,
        sessionId: sid,
        totalSeq: chunks.length,
      })
      } catch {
        resolve({ ok: false, code: "aborted" })
      }
      })()
    })
  }

  const sendStart = (sid: string, maxMs: number) => {
    if (deps.engineKind === "external") {
      deps.send({
        type: "voice.stt.start",
        v: 1,
        sessionId: sid,
        engine: "external",
        format: "wav",
        sampleRate: LOCAL_STT_SAMPLE_RATE,
        channels: LOCAL_STT_CHANNELS,
        lang,
        privacy_ack_external_v1: true,
        ...(externalTarget?.identity ? { external_target_identity: externalTarget.identity } : {}),
      })
      return
    }
    if (sid === parentSessionId) {
      handlers.onClassicStartSent?.(sid)
    }
    deps.send({
      type: "voice.stt.start",
      v: 1,
      sessionId: sid,
      ...(modelId ? { modelId } : {}),
      ...(deps.engineKind === "system" ? { engine: "system" as const } : {}),
      format: "wav",
      sampleRate: LOCAL_STT_SAMPLE_RATE,
      channels: LOCAL_STT_CHANNELS,
      lang,
      maxMs,
      // P1: server-enforced privacy ack (chrome.storage alone is not enough)
      privacy_ack_v2: true,
    })
  }

  /**
   * Record one segment: wait segmentMs or user stop(), then return WAV.
   */
  const recordSegment = async (segmentMs: number, gen: number, onReady: () => void): Promise<Uint8Array | null> => {
    const handle = await beginCapture({ maxMs: segmentMs, onLevel: handlers.onLevel })
    if (dead || aborted || !wantListening || gen !== loopGen) {
      try {
        handle.abort()
      } catch {
        /* */
      }
      return null
    }
    capture = handle

    await new Promise<void>((resolve) => {
      let settled = false
      const done = () => {
        if (settled) return
        settled = true
        clearSegmentTimer()
        segmentStopTrigger = null
        resolve()
      }
      segmentStopTrigger = done
      segmentTimer = setTimeout(done, segmentMs)
      // Install stop/abort handling before announcing a ready microphone.
      onReady()
      if (!wantListening || pendingSoftStop || dead || aborted || gen !== loopGen) done()
    })

    if (capture === handle) capture = null
    if (dead || aborted || gen !== loopGen) {
      try {
        handle.abort()
      } catch {
        /* */
      }
      return null
    }
    try {
      return await handle.stop()
    } catch (e: any) {
      if (e?.code === "aborted" || aborted) return null
      throw e
    }
  }

  const runClassic = async (gen: number) => {
    try {
      if (deps.engineKind === "external") {
        const granted = await readExternalAck()
        if (dead || aborted || gen !== loopGen || !wantListening) return
        if (!granted) {
          handlers.onError("need_privacy_ack")
          handlers.onEnd()
          reset()
          return
        }
      }
      const handle = await beginCapture({
        maxMs: deps.engineKind === "external" ? hardCapMs : LOCAL_STT_MAX_RECORD_MS,
        onLevel: handlers.onLevel,
      })
      if (dead || aborted || gen !== loopGen) {
        handle.abort()
        return
      }
      if (deps.engineKind === "external" && !externalTarget?.isCurrent()) {
        handle.abort()
        handlers.onError("external_configuration_changed")
        handlers.onEnd()
        reset()
        return
      }
      capture = handle
      // C1 / D1c: do NOT voice.stt.start until upload. Companion arms 10s idle
      // on start with zero chunks during record → forceAbort (classic ≥10s).
      if (dead || aborted) {
        handle.abort()
        return
      }
      handlers.onStart()
    } catch (e: unknown) {
      if (dead || aborted || gen !== loopGen) return
      handlers.onError(classifyMicrophoneOpenError(e))
      handlers.onEnd()
      reset()
    }
  }

  /**
   * M2 streaming continuous: PCM chunks live + partial_request → interim hypothesis;
   * window end → single final commit (F3: no mid-window finalChunk).
   * Window length honors segmentCapMs (F1), default ~8s when realtime.
   */
  const runStreamingContinuous = async (gen: number) => {
    try {
      let reportedStart = false
      let emittedAnyFinal = false
      while (!dead && wantListening && gen === loopGen) {
        const remaining = hardCapMs - (Date.now() - wallStart)
        if (remaining < 200) break

        // F1: honor near-realtime segmentCapMs (not always 45s)
        const windowMs = Math.min(segmentCapMs, deps.engineKind === "external" ? hardCapMs : LOCAL_STT_MAX_RECORD_MS, remaining)
        segmentIndex += 1
        const segSid = `${parentSessionId}-s${segmentIndex}`
        sessionId = segSid
        phase = "recording"
        streamSeq = 0
        streamStable = ""
        streamPrevHypothesis = ""
        partialPollMs = STREAM_PARTIAL_POLL_DEFAULT_MS
        let sessionStarted = false
        const startupPcm = new Uint8Array(LOCAL_STT_SAMPLE_RATE * 2 * 2)
        let startupBytes = 0, startupFull = false
        const captureController = new AbortController()
        const sendPcm = (pcm: Uint8Array) => {
          const chunks = splitIntoChunks(pcm, LOCAL_STT_MAX_CHUNK_RAW_BYTES)
          for (const c of chunks) {
            deps.send({
              type: "voice.stt.chunk",
              v: 1,
              sessionId: segSid,
              seq: streamSeq,
              data: uint8ToBase64(c),
            })
            streamSeq += 1
          }
        }

        // N3: soft-stop may arrive while we await gUM — honor after resolve
        if (pendingSoftStop || !wantListening) {
          pendingSoftStop = false
          if (!dead) {
            handlers.onEnd()
            reset()
          }
          return
        }

        // F7: open mic first, then voice.stt.start (avoid idle abort during gUM)
        try {
          const handle = await beginPcmStream({
            signal: captureController.signal,
            maxMs: windowMs,
            onLevel: handlers.onLevel,
            onPcmChunk: (pcm) => {
              if (dead || aborted || gen !== loopGen || sessionId !== segSid) return
              if (startupFull || pcm.length === 0) return
              if (sessionStarted) sendPcm(pcm)
              else {
                const keep = Math.min(pcm.length, startupPcm.length - startupBytes)
                startupPcm.set(pcm.subarray(0, keep), startupBytes)
                startupBytes += keep
                if (keep !== pcm.length) {
                  startupFull = true
                  captureController.abort()
                }
              }
            },
          })
          if (dead || gen !== loopGen) { handle.abort(); return }
          pcmStream = handle
        } catch (e: any) {
          if (dead || gen !== loopGen) return
          handlers.onError(classifyMicrophoneOpenError(e))
          handlers.onEnd()
          reset()
          return
        }

        // N3: soft stop during gUM — release mic, clean end (no full window)
        if (dead || gen !== loopGen) {
          try {
            pcmStream?.abort()
          } catch {
            /* */
          }
          pcmStream = null
          return
        }
        if (aborted || pendingSoftStop || !wantListening) {
          try {
            pcmStream?.abort()
          } catch {
            /* */
          }
          pcmStream = null
          pendingSoftStop = false
          if (aborted) {
            handlers.onError("aborted")
          }
          if (!dead) {
            handlers.onEnd()
            reset()
          }
          return
        }

        deps.send({
          type: "voice.stt.start",
          v: 1,
          sessionId: segSid,
          ...(modelId ? { modelId } : {}),
          ...(deps.engineKind === "system" ? { engine: "system" as const } : {}),
          format: "pcm_s16le",
          sampleRate: LOCAL_STT_SAMPLE_RATE,
          channels: LOCAL_STT_CHANNELS,
          lang,
          maxMs: windowMs,
          // P1: same wire gate as classic WAV start — continuous/hold path must not omit
          privacy_ack_v2: true,
        })
        sessionStarted = true
        handlers.onSegmentedSessionOpened?.(parentSessionId)
        if (startupBytes) sendPcm(startupPcm.subarray(0, startupBytes))
        startupPcm.fill(0)
        if (startupFull) {
          wantListening = false
          pendingSoftStop = true
          handlers.onError("startup_timeout")
        }
        // Permission/capture acquisition is still "starting". Report listening
        // only once capture is ready; later windows use onSegmentContinue.
        if (!reportedStart && !startupFull) {
          reportedStart = true
          handlers.onStart()
        }

        // Adaptive partial poll: setTimeout chain paced by last hypothesis `ms`
        clearPartialTimer()
        const schedulePartialPoll = () => {
          clearPartialTimer()
          if (dead || aborted || gen !== loopGen || sessionId !== segSid) return
          if (phase !== "recording") return
          partialTimer = setTimeout(() => {
            partialTimer = null
            if (dead || aborted || gen !== loopGen || sessionId !== segSid) return
            if (phase !== "recording") return
            deps.send({
              type: "voice.stt.partial_request",
              v: 1,
              sessionId: segSid,
            })
            // Reschedule with current pace (updated when hypothesis with ms arrives)
            schedulePartialPoll()
          }, partialPollMs)
        }
        schedulePartialPoll()

        // Wait until window ends, user stop, or hard cap
        await new Promise<void>((resolve) => {
          let settled = false
          const done = () => {
            if (settled) return
            settled = true
            clearSegmentTimer()
            segmentStopTrigger = null
            resolve()
          }
          segmentStopTrigger = done
          // Soft-stop already requested before wait armed → end immediately
          if (pendingSoftStop || !wantListening) {
            pendingSoftStop = false
            done()
            return
          }
          segmentTimer = setTimeout(done, windowMs)
        })

        clearPartialTimer()
        const handle = pcmStream
        pcmStream = null
        if (handle) {
          try {
            await handle.stop()
          } catch {
            /* */
          }
        }

        if (dead || gen !== loopGen) return
        if (aborted) {
          deps.send({ type: "voice.stt.abort", v: 1, sessionId: segSid })
          handlers.onError("aborted")
          handlers.onEnd()
          reset()
          return
        }

        // Mid-stream soft error already aborted this server session (`sessionId !== segSid`):
        // skip `voice.stt.end` on the dead session and roll cleanly to the next window (`R38-P0-02`).
        if (sessionId !== segSid) {
          if (!wantListening) break
          handlers.onSegmentContinue?.()
          continue
        }

        // Final decode for this window — single commit (F3)
        phase = "waiting"
        handlers.onCaptureStopped?.()
        if (streamSeq === 0) {
          // No audio captured this window: explicitly abort the opened server
          // segment (`voice.stt.start` was already sent) so `current` never leaks (`R39-P1-04`).
          try {
            deps.send({ type: "voice.stt.abort", v: 1, sessionId: segSid })
          } catch {
            /* */
          }
          if (!wantListening) break
          handlers.onSegmentContinue?.()
          continue
        }
        const result = await new Promise<
          { ok: true; text: string; postprocessed?: boolean } | { ok: false; code: string }
        >(
          (resolve) => {
            pending = { sessionId: segSid, resolve }
            armPendingTimer(segSid)
            deps.send({
              type: "voice.stt.end",
              v: 1,
              sessionId: segSid,
              totalSeq: streamSeq,
            })
          },
        )

        if (dead || gen !== loopGen) return
        if (result.ok === false) {
          const streamErr = result.code
          if (streamErr === "aborted" || aborted) {
            handlers.onError("aborted")
            handlers.onEnd()
            reset()
            return
          }
          if (streamErr === "empty_result") {
            softFailStreak = 0
            handlers.onResult({ interim: "", finalChunk: "" })
          } else if (streamErr === "stop_grace_timeout") {
            softFailStreak = 0
            handlers.onResult({ interim: "", finalChunk: "" })
            if (emittedAnyFinal) {
              handlers.onSoftSegmentError?.("infer_timeout", { partialStop: true })
            }
            break
          } else if (isSoftSttSegmentError(streamErr) && wantListening) {
            softFailStreak += 1
            handlers.onResult({ interim: "", finalChunk: "" })
            if (softFailStreak >= SOFT_FAIL_MAX) {
              handlers.onError(streamErr)
              handlers.onEnd()
              reset()
              return
            }
            // Non-terminal recoverable segment failure: surface banner without
            // putting the UI into terminal `error` while recording continues (`R37-P0-02`).
            handlers.onSoftSegmentError?.(streamErr)
          } else if (isSoftSttSegmentError(streamErr) && !wantListening && emittedAnyFinal) {
            // Trailing-segment recoverable error during graceful Stop after earlier
            // finals already committed: preserve recognized text and inform user (`R40-P1-05`).
            handlers.onResult({ interim: "", finalChunk: "" })
            handlers.onSoftSegmentError?.(streamErr, { partialStop: true })
            break
          } else {
            // conflict/busy/oom: try reclaim then hard stop (do not soft-loop max-1)
            if (streamErr === "resource_conflict" || streamErr === "session_busy") {
              try {
                deps.send({ type: "voice.stt.abort", v: 1, sessionId: segSid })
              } catch {
                /* */
              }
              await new Promise((r) => setTimeout(r, 200))
              // The abort's own "aborted" ACK may have torn us down during the
              // wait (no-pending kill path) — do not fire handlers a second time.
              if (dead || gen !== loopGen) return
            }
            handlers.onError(streamErr)
            handlers.onEnd()
            reset()
            return
          }
        } else if (result.text.trim()) {
          softFailStreak = 0
          emittedAnyFinal = true
          // Window commit: one finalChunk for the whole window text
          handlers.onResult({
            interim: "",
            finalChunk: result.text.trim(),
            ...(result.postprocessed === true ? { postprocessed: true } : {}),
          })
          streamStable = result.text.trim()
        } else {
          softFailStreak = 0
          handlers.onResult({ interim: "", finalChunk: "" })
        }

        if (!wantListening || aborted || mode === "classic") break
        handlers.onSegmentContinue?.()
      }

      if (!dead) handlers.onEnd()
      reset()
    } catch {
      if (!dead) {
        handlers.onError("unknown")
        handlers.onEnd()
      }
      reset()
    }
  }

  const runContinuous = async (gen: number) => {
    if (streamPartial) {
      await runStreamingContinuous(gen)
      return
    }
    try {
      let captureStarted = false
      let emittedAnyFinal = false
      while (!dead && wantListening && gen === loopGen) {
        const remaining = hardCapMs - (Date.now() - wallStart)
        // Allow short test segments (<800ms wall hardCap with tiny segmentCapMs)
        if (remaining < Math.min(50, segmentCapMs)) break

        const segmentMs = Math.min(segmentCapMs, deps.engineKind === "external" ? hardCapMs : LOCAL_STT_MAX_RECORD_MS, remaining)
        segmentIndex += 1
        const segSid = `${parentSessionId}-s${segmentIndex}`
        sessionId = segSid
        phase = "recording"

        // Do NOT voice.stt.start until upload: companion arms 10s idle on start
        // with zero chunks during record → forceAbort (Pi D1c blocker #2).
        let wav: Uint8Array | null
        try {
          wav = await recordSegment(segmentMs, gen, () => {
            if (!captureStarted) {
              captureStarted = true
              handlers.onStart()
            }
          })
        } catch (e: any) {
          if (dead || gen !== loopGen) return
          handlers.onError(classifyMicrophoneOpenError(e))
          handlers.onEnd()
          reset()
          return
        }

        if (dead || gen !== loopGen) return
        if (aborted || wav == null) {
          // User abort or cancelled before audio
          if (aborted) {
            handlers.onError("aborted")
          }
          handlers.onEnd()
          reset()
          return
        }

        // Open STT session then immediately stream chunks (keeps idle timer happy).
        handlers.onSegmentedSessionOpened?.(parentSessionId)
        let result = await uploadAndWait(segSid, wav, segmentMs)
        // Conflict: abort any stale holder then one retry (must free max-1 slot).
        if (
          result.ok === false &&
          (result.code === "resource_conflict" || result.code === "session_busy") &&
          !dead &&
          !aborted &&
          gen === loopGen
        ) {
          const retrySid = `${segSid}-r1`
          // V1/L10: adopt the retry sid BEFORE abort+backoff. The rejected sid's
          // chunk/end session_unknown rejects and the abort's own error ACK land
          // during the sleep; with the old sid still current they hit the
          // no-pending kill path (onError+onEnd+reset) and orphaned this retry.
          sessionId = retrySid
          deps.send({ type: "voice.stt.abort", v: 1, sessionId: segSid })
          // Best-effort: also abort parent-prefixed sessions from this capture
          deps.send({ type: "voice.stt.abort", v: 1, sessionId: parentSessionId })
          await new Promise((r) => setTimeout(r, 250))
          if (dead || aborted || gen !== loopGen) return
          // Belt-and-suspenders: never upload the retry without a subscription.
          ensureSub()
          result = await uploadAndWait(retrySid, wav, segmentMs)
        }
        if (dead || gen !== loopGen) return

        if (result.ok === false) {
          const errCode = result.code
          if (errCode === "aborted" || aborted) {
            handlers.onError("aborted")
            handlers.onEnd()
            reset()
            return
          }
          // `empty_result` (incl. stop-grace timeout after user clicked Stop) MUST NOT
          // emit terminal `onError("empty_result")` and discard earlier recognized segments (`R38-P1-03`).
          if (errCode === "empty_result") {
            softFailStreak = 0
            if (!wantListening) break
            handlers.onSegmentContinue?.()
            continue
          }
          if (errCode === "stop_grace_timeout") {
            softFailStreak = 0
            if (emittedAnyFinal) {
              handlers.onSoftSegmentError?.("infer_timeout", { partialStop: true })
            }
            break
          }
          if (isHardSttSegmentError(errCode) || errCode === "oom") {
            handlers.onError(errCode)
            handlers.onEnd()
            reset()
            return
          }
          // Soft only after end() failures that drop companion bound
          if (isSoftSttSegmentError(errCode) && wantListening) {
            softFailStreak += 1
            if (softFailStreak >= SOFT_FAIL_MAX) {
              handlers.onError(errCode)
              handlers.onEnd()
              reset()
              return
            }
            // Non-terminal recoverable segment failure: keep recording owner & finals intact (`R37-P0-02`).
            handlers.onSoftSegmentError?.(errCode)
            handlers.onSegmentContinue?.()
            continue
          }
          if (isSoftSttSegmentError(errCode) && !wantListening && emittedAnyFinal) {
            // Trailing-segment recoverable failure during graceful Stop after earlier
            // finals committed: keep recognized text and inform user (`R40-P1-05`).
            handlers.onSoftSegmentError?.(errCode, { partialStop: true })
            break
          }
          // resource_conflict after retry, payload_too_large, etc. → hard stop
          handlers.onError(errCode)
          handlers.onEnd()
          reset()
          return
        }

        softFailStreak = 0
        if (result.text.trim()) {
          emittedAnyFinal = true
          handlers.onResult({
            interim: "",
            finalChunk: result.text,
            ...(result.postprocessed === true ? { postprocessed: true } : {}),
          })
        }

        if (!wantListening || aborted) break

        // Resume listening chrome between segments
        handlers.onSegmentContinue?.()
      }

      if (!dead) handlers.onEnd()
      reset()
    } catch {
      if (!dead) {
        handlers.onError("unknown")
        handlers.onEnd()
      }
      reset()
    }
  }

  return {
    start(langOrOpts?: SpeechAdapterStartArg) {
      if (dead) return
      if (phase !== "idle") return

      aborted = false
      wantListening = true
      lang = VOICE_DEFAULT_LANG
      let sid = ""
      let mid = deps.modelId
      mode = "classic"
      hardCapMs = VOICE_CONTINUOUS_HARD_CAP_MS
      segmentCapMs = LOCAL_STT_MAX_RECORD_MS
      streamPartial = false

      if (typeof langOrOpts === "string") {
        lang = langOrOpts || VOICE_DEFAULT_LANG
      } else if (langOrOpts && typeof langOrOpts === "object") {
        if (langOrOpts.lang) lang = langOrOpts.lang
        if (langOrOpts.sessionId) sid = langOrOpts.sessionId
        if (langOrOpts.modelId) mid = langOrOpts.modelId
        if (langOrOpts.mode === "continuous") mode = "continuous"
        if (typeof (langOrOpts as { hardCapMs?: number }).hardCapMs === "number") {
          hardCapMs = (langOrOpts as { hardCapMs: number }).hardCapMs
        }
        if (typeof (langOrOpts as { segmentMs?: number }).segmentMs === "number") {
          segmentCapMs = Math.max(
            20,
            Math.min(LOCAL_STT_MAX_RECORD_MS, (langOrOpts as { segmentMs: number }).segmentMs),
          )
        }
        if ((langOrOpts as { streamPartial?: boolean }).streamPartial === true) {
          streamPartial = true
          // Prefer near-realtime segment defaults when streaming
          if (mode === "continuous" && segmentCapMs >= LOCAL_STT_MAX_RECORD_MS) {
            segmentCapMs = LOCAL_STT_NEAR_REALTIME_SEGMENT_MS
          }
        }
        // large-v3-turbo: progressive re-decode is too heavy (loads full model often).
        // Force final-only continuous windows even if caller asked for streamPartial.
        if (mid === "large-v3-turbo" || modelId === "large-v3-turbo") {
          streamPartial = false
          segmentCapMs = LOCAL_STT_MAX_RECORD_MS
        }
        // #259: SAPI is batch — no progressive hypotheses for system sessions.
        if (deps.engineKind === "system") {
          streamPartial = false
          segmentCapMs = LOCAL_STT_MAX_RECORD_MS
        }
        if (deps.engineKind === "external") {
          externalTarget = langOrOpts.externalTarget
          mode = "classic"
          streamPartial = false
          segmentCapMs = hardCapMs
        }
      }

      if (!sid) {
        handlers.onError("session_busy")
        handlers.onEnd()
        return
      }
      if (deps.engineKind === "external" && !externalTarget?.isCurrent()) {
        handlers.onError(externalTarget ? "external_configuration_changed" : "external_unconfigured")
        handlers.onEnd()
        reset()
        return
      }

      // Whisper and OpenAI-compatible ASR take a primary language. SAPI takes a culture.
      if (deps.engineKind !== "system") lang = lang.split("-")[0].toLowerCase()
      parentSessionId = sid
      sessionId = sid
      modelId = mid || deps.modelId || ""
      if (mode === "classic" && streamPartial) {
        // Progressive preview for ordinary dictation, with one bounded final.
        // Leave transport/drain time before the daemon's 45 s recording lease expires.
        hardCapMs = LOCAL_STT_MAX_RECORD_MS - 1_000
        segmentCapMs = LOCAL_STT_MAX_RECORD_MS - 1_000
      }
      ensureSub()
      phase = "recording"
      wallStart = Date.now()
      segmentIndex = 0
      loopGen += 1
      const gen = loopGen

      if (streamPartial) {
        void runStreamingContinuous(gen)
      } else if (mode === "continuous") {
        void runContinuous(gen)
      } else {
        void runClassic(gen)
      }
    },

    stop() {
      if (dead) return
      if (phase === "idle") return

      wantListening = false

      // Continuous: finish current segment early, then exit after upload / end stream
      if (mode === "continuous" || streamPartial) {
        if (phase === "recording") {
          // N3: if window wait not armed yet (still in gUM), mark pending soft stop
          if (!segmentStopTrigger) {
            pendingSoftStop = true
          }
          segmentStopTrigger?.()
        }
        // Waiting for companion infer: re-arm capped by BOTH stopGrace AND the
        // original absolute inference deadline (`R41-P1-03`).
        if ((phase === "waiting" || phase === "uploading") && pending && sessionId) {
          armPendingTimer(sessionId, true)
        }
        return
      }

      // classic
      if (phase === "uploading" || phase === "waiting") {
        return
      }

      const handle = capture
      capture = null
      if (!handle) {
        // L10: double-click stop while the first stop's upload chain is in
        // flight — ignore the repeat instead of aborting the upload (which
        // silently discarded the whole recording).
        if (stopChainInFlight) return
        aborted = true
        handlers.onError("aborted")
        handlers.onEnd()
        reset()
        return
      }

      stopChainInFlight = true
      const genAtStop = loopGen
      void handle
        .stop()
        .then(async (wav) => {
          const sid = sessionId
          if (!sid) return
          if (dead || aborted || genAtStop !== loopGen) return
          // Open STT session then immediately stream chunks (keeps idle timer happy).
          let result = await uploadAndWait(sid, wav, LOCAL_STT_MAX_RECORD_MS)
          if (
            result.ok === false &&
            (result.code === "resource_conflict" || result.code === "session_busy") &&
            !dead &&
            genAtStop === loopGen
          ) {
            const retrySid = `${sid}-r1`
            // V1: adopt the retry sid BEFORE abort+backoff. The rejected sid's
            // chunk/end session_unknown rejects and the abort's own error ACK
            // land during the sleep; with the old sid still current they hit
            // the no-pending kill path (onError+onEnd+reset) and turned this
            // retry into a zombie (no subscription, pending never settled).
            sessionId = retrySid
            deps.send({ type: "voice.stt.abort", v: 1, sessionId: sid })
            await new Promise((r) => setTimeout(r, 250))
            if (dead || genAtStop !== loopGen) return
            // Belt-and-suspenders: never upload the retry without a subscription.
            ensureSub()
            result = await uploadAndWait(retrySid, wav, LOCAL_STT_MAX_RECORD_MS)
          }
          if (dead || genAtStop !== loopGen) return
          if (result.ok === false) {
            const errCode = result.code
            // User-stop timeout uses empty_result so we can onEnd without a banner.
            if (errCode !== "empty_result") {
              handlers.onError(errCode === "aborted" ? "aborted" : errCode)
            }
          } else if (result.text.trim()) {
            handlers.onResult({
              interim: "",
              finalChunk: result.text,
              ...(result.postprocessed === true ? { postprocessed: true } : {}),
            })
          }
          handlers.onEnd()
          reset()
        })
        .catch((e: unknown) => {
          if (aborted || dead || genAtStop !== loopGen) return
          handlers.onError(classifyMicrophoneOpenError(e))
          handlers.onEnd()
          reset()
        })
    },

    abort() {
      if (dead) return
      aborted = true
      wantListening = false
      loopGen += 1
      clearSegmentTimer()
      clearPartialTimer()
      segmentStopTrigger?.()
      segmentStopTrigger = null
      const sid = sessionId
      const handle = capture
      capture = null
      try {
        handle?.abort()
      } catch {
        /* */
      }
      if (pcmStream) {
        try {
          pcmStream.abort()
        } catch {
          /* */
        }
        pcmStream = null
      }
      // voice.stt.end is the first point Companion may POST. Earlier chunks are not a send.
      const externalSent = deps.engineKind === "external" && phase === "waiting"
      if (sid) {
        try {
          deps.send({ type: "voice.stt.abort", v: 1, sessionId: sid })
        } catch {
          /* */
        }
      }
      finishPending({ ok: false, code: "aborted" })
      handlers.onError(externalSent ? "external_cancel_sent" : "aborted")
      handlers.onEnd()
      reset()
    },

    destroy() {
      dead = true
      aborted = true
      wantListening = false
      pendingSoftStop = true
      loopGen += 1
      clearSegmentTimer()
      clearPartialTimer()
      // Fire wait resolvers so streaming coroutines do not hang (Pi destroy nit)
      try {
        segmentStopTrigger?.()
      } catch {
        /* */
      }
      segmentStopTrigger = null
      const sid = sessionId
      const handle = capture
      capture = null
      try {
        handle?.abort()
      } catch {
        /* */
      }
      if (pcmStream) {
        try {
          pcmStream.abort()
        } catch {
          /* */
        }
        pcmStream = null
      }
      if (sid) {
        try {
          deps.send({ type: "voice.stt.abort", v: 1, sessionId: sid })
        } catch {
          /* */
        }
      }
      finishPending({ ok: false, code: "aborted" })
      reset()
    },
  }
}
