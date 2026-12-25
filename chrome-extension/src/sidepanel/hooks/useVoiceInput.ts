/**
 * Wire STT adapter (browser Web Speech | local Companion) + pure SM for InputArea.
 * Path B M1: engine factory; never silent-fallback local → browser.
 * Gated exception (voice.autoFallbackToBrowser, default on): engine=local but the
 * active model is not ready → this session runs on the browser engine with a
 * visible banner (LOCAL_FALLBACK_BROWSER_BANNER). Per-session only — never
 * writes sttEngine config. companion_disconnected / binary_missing unchanged.
 */

import { useCallback, useEffect, useRef, useState } from "react"
import {
  detectSpeechRecognition,
  maxListenMsForSession,
  VOICE_CONTINUOUS_SOFT_CAP_MS,
  VOICE_DEFAULT_LANG,
  VOICE_MAX_LISTEN_MS,
  type VoiceDictationMode,
  type ChatDictationLanguage,
} from "../voice/detect"
import {
  detectLocalMediaCapture,
  LOCAL_STT_NEAR_REALTIME_SEGMENT_MS,
} from "../voice/local-stt-detect"
import { reduceVoiceSession } from "../voice/session-reducer"
import {
  mergeFinalTranscript,
  isEmptyFinals,
  voiceLiveComposerText,
} from "../voice/text-merge"
import {
  initialVoiceSession,
  type VoiceDraftProvenance,
  type VoicePageTarget,
  type VoiceSessionState,
} from "../voice/types"
import {
  LOCAL_FALLBACK_BROWSER_BANNER,
  SYSTEM_FALLBACK_BANNER,
  SYSTEM_UNAVAILABLE_BROWSER_BANNER,
  mapLocalSttError,
} from "../voice/error-map"
import { createSttAdapter, type SttEngineKind } from "../voice/stt-engine"
import {
  detectChainPlatform,
  resolveSystemEngineSelection,
  shouldEscalateBrowserToSystem,
} from "../voice/stt-engine-chain"
import { externalEngineErrorAction, externalRecordCap, externalRecordingTarget, externalShouldRefine, externalStopNotice, externalWaitingCopy, readStoredExternalPrivacyAck } from "../voice/external-asr-ui"
import type { VoiceExternalState } from "../types"
import type { SpeechAdapter } from "../voice/web-speech-adapter"

/** Soft-cap hint while a continuous session keeps listening. */
const CONTINUOUS_LISTEN_HINT = "仍在连续听写，可点麦克风结束"
/** Bounded wait for ASR refine reply before falling back to raw transcript (`R34-P1-04`). */
const VOICE_REFINE_TIMEOUT_MS = 15_000

function newSessionId(): string {
  return `v-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`
}

function sendViaRuntime(msg: Record<string, unknown>): void {
  try {
    if (typeof chrome !== "undefined" && chrome.runtime?.sendMessage) {
      chrome.runtime.sendMessage(msg)
    }
  } catch {
    /* SW missing */
  }
}

/**
 * Send `voice.refine.request` and report sync throw, negative ACK (`{ ok: false }`),
 * `chrome.runtime.lastError`, or rejected messaging Promise exactly once (`R34-P1-04`).
 */
function sendRefineViaRuntime(
  msg: Record<string, unknown>,
  onFailure: () => void,
): void {
  let failed = false
  const failOnce = () => {
    if (failed) return
    failed = true
    onFailure()
  }
  try {
    if (typeof chrome === "undefined" || !chrome.runtime?.sendMessage) {
      failOnce()
      return
    }
    const maybePromise = chrome.runtime.sendMessage(msg, (res: any) => {
      if (chrome.runtime?.lastError || res?.ok === false) {
        failOnce()
      }
    }) as unknown as Promise<any> | undefined
    if (maybePromise && typeof maybePromise.then === "function") {
      maybePromise.then(
        (res) => {
          if (res && res.ok === false) failOnce()
        },
        () => failOnce(),
      )
    }
  } catch {
    failOnce()
  }
}

function subscribeRuntime(handler: (msg: any) => void): () => void {
  if (typeof chrome === "undefined" || !chrome.runtime?.onMessage) {
    return () => {}
  }
  const listener = (msg: any) => {
    if (
      msg &&
      typeof msg.type === "string" &&
      (msg.type.startsWith("voice.stt.") || msg.type.startsWith("voice.refine."))
    ) {
      handler(msg)
    }
    return false
  }
  chrome.runtime.onMessage.addListener(listener)
  return () => {
    try {
      chrome.runtime.onMessage.removeListener(listener)
    } catch {
      /* */
    }
  }
}

/**
 * Per-session browser fallback decision (voice.autoFallbackToBrowser).
 * Pure + exported for tests. Engages ONLY when the voice.model.state mirror
 * is hydrated AND the active model is confirmed not ready — unknown readiness
 * stays fail-closed (no silent cloud STT in the hydration window).
 */
export function resolveLocalFallbackActive(args: {
  configuredEngine: SttEngineKind
  autoFallbackToBrowser?: boolean
  companionConnected?: boolean
  localStateHydrated?: boolean
  localModelReady?: boolean
}): boolean {
  return (
    args.configuredEngine === "local" &&
    args.autoFallbackToBrowser !== false &&
    args.companionConnected === true &&
    args.localStateHydrated === true &&
    args.localModelReady === false
  )
}

export type UseVoiceInputOpts = {  /** Composer text at listen start (snapshot). Receives session destination (`R33-P0-01`). */
  getBaseText: (destination?: "composer" | "page") => string
  language?: ChatDictationLanguage
  /** Apply merged draft (never auto-send). `destination` + `owner` + `finalCommit` + `pageTarget` bind delivery to the accepted session (`R31-P0-01`, `R32-P0-01`, `R33-P0-01`, `R33-P0-02`, `R34-P0-03`). */
  onDraft: (
    text: string,
    meta?: {
      postprocessed?: boolean
      provenance?: VoiceDraftProvenance
      owner?: string | null
      destination?: "composer" | "page"
      finalCommit?: boolean
      sessionId?: string
      pageTarget?: VoicePageTarget
    },
  ) => void
  /** Capture current draft owner & provenance when starting a voice session (`R31-P0-01`, `R33-P0-01`). */
  getDraftProvenance?: (destination?: "composer" | "page") => { owner: string | null; provenance: VoiceDraftProvenance }
  /**
   * Conditionally retract voice-owned speculative flushed finals for a prior
   * composer owner after thread switch (`R37-P1-03`). Must only overwrite when
   * that owner's current stored draft still equals `expectedCurrent`.
   */
  retractOwnerDraft?: (
    owner: string | null,
    baseText: string,
    expectedCurrent: string,
    provenance: VoiceDraftProvenance | null,
  ) => void
  /** Monotonic composer draft revision (bumps on text or threadRef edits, `R34-P1-03`). */
  getDraftRevision?: () => number
  /** Local capture RMS 0–1. */
  onLevel?: (level: number) => void
  /** Active thread — switch aborts. */
  threadId: string | null
  /** SoT: no start while threadBusy. */
  allowStart: boolean
  enabled: boolean
  /** Browser Web Speech privacy ack (v1). */
  privacyAck: boolean
  onNeedPrivacyAck: () => void
  onNeedPermissionBootstrap: (engine: SttEngineKind) => void
  /**
   * STT engine from store mirror / lastKnown.
   * When "local", never fall back to Web Speech — except the gated per-session
   * model-missing fallback below (autoFallbackToBrowser).
   */
  sttEngine?: SttEngineKind
  /** Companion WS connected. */
  companionConnected?: boolean
  /** Local model + binary readiness (from voice.model.state mirror). */
  localReady?: { model: boolean; binary: boolean }
  /**
   * True once the first voice.model.state mirror has arrived. The per-session
   * browser fallback only engages when hydrated — otherwise "unknown readiness"
   * would be misread as model_missing and silently prefer cloud STT.
   */
  localStateHydrated?: boolean
  /**
   * Companion voice.autoFallbackToBrowser (default true). When false, a missing
   * local model keeps the fail-closed model_missing banner + 去设置 CTA.
   */
  autoFallbackToBrowser?: boolean
  /** Path B privacy ack v2 (required for local). */
  privacyAckV2?: boolean
  onNeedPrivacyAckV2?: () => void
  /** Active whisper model id for voice.stt.start. */
  modelId?: string
  /** One desktop-authorized parent session, including its streamed segments. */
  desktopVoiceSession?: string
  /**
   * Dictation+ mode (SoT). classic = M1 45s; continuous = browser restart + long hard cap.
   * Local engine always uses classic caps until D1c segments.
   */
  dictationMode?: VoiceDictationMode
  /** Continuous / Refiner privacy ack v3. */
  privacyAckV3?: boolean
  onNeedPrivacyAckV3?: () => void
  /** ASR Refiner opt-in (default false). */
  asrRefinerEnabled?: boolean
  /**
   * Current composer/page text for dirty check while refining.
   * If undefined, refine always applies (no ownership gate).
   */
  getCurrentDraft?: (destination?: "composer" | "page") => string
  /**
   * Prefer near-real-time feedback: local continuous uses shorter segments.
   * Browser path always has word-level interim when interimResults is on.
   */
  realtimeStreaming?: boolean
  /**
   * #259: voice.system.state mirror (win32 + helper pinned + System.Speech ok
   * → system engine selectable / browser→system escalation eligible).
   * Null/absent = probe unknown → fail-closed (no system hop).
   */
  systemState?: {
    platform: "win32" | "other"
    helper: { ok: boolean; reason?: string; message?: string; pinned?: boolean }
    systemSpeech: { available: boolean; reason?: string }
  } | null
  /** External chat ASR budget from voice.model.state. Absent values use the saved factory, not the 45s local cap. */
  externalMaxDurationMs?: number | null
  externalState?: VoiceExternalState
  externalMaxBytes?: number
  externalRequestTimeoutMs?: number
  /** Fires when a recording session actually starts (`USER_TOGGLE_START`, `R46-P1-04`). */
  onSessionStarted?: () => void
  /** Fires when a non-hold start attempt (e.g., superseding composer mic click) fails before recording starts (`R46-P1-04`). */
  onUnstartedStartFailed?: () => void
}

export function useVoiceInput(opts: UseVoiceInputOpts) {
  const configuredEngine: SttEngineKind =
    opts.sttEngine === "local"
      ? "local"
      : opts.sttEngine === "system"
        ? "system"
        : opts.sttEngine === "external"
          ? "external"
          : "browser"
  /**
   * Gated per-session fallback: engine=local, model confirmed missing (mirrors
   * the localGateError model_missing branch — companion connected, state mirror
   * hydrated, model not ready; binary state irrelevant since model_missing is
   * checked first), and the companion autoFallbackToBrowser pref not disabled.
   * Runs the session on the browser adapter with a visible banner; never writes
   * sttEngine config. Un-hydrated state stays fail-closed (no fallback).
   */
  const localFallbackActive = resolveLocalFallbackActive({
    configuredEngine,
    autoFallbackToBrowser: opts.autoFallbackToBrowser,
    companionConnected: opts.companionConnected,
    localStateHydrated: opts.localStateHydrated,
    localModelReady: opts.localReady?.model,
  })
  /**
   * #259 third hop. configured "system" resolves to the system engine only on
   * win32 with the probe green (voice.system.state); otherwise fail-closed to
   * browser. systemFallbackRef is the sticky per-session browser→system
   * escalation (network-class browser error on win32) — visible banner, never
   * a config write.
   */
  const chainPlatformRef = useRef(detectChainPlatform())
  const systemAvailable =
    opts.systemState?.platform === "win32" &&
    opts.systemState?.helper?.ok === true &&
    opts.systemState?.systemSpeech?.available === true
  const systemAvailableRef = useRef(systemAvailable)
  systemAvailableRef.current = systemAvailable
  const systemFallbackRef = useRef(false)
  const systemSelection = resolveSystemEngineSelection({
    platform: chainPlatformRef.current,
    configured: configuredEngine === "local" || configuredEngine === "system" ? configuredEngine : "browser",
    systemAvailable,
  })
  /** Effective engine for adapter/session; configured engine otherwise. */
  const engine: SttEngineKind = configuredEngine === "external"
    ? "external"
    : systemFallbackRef.current
      ? "system"
      : localFallbackActive
        ? "browser"
        : systemSelection.engine
  /** Configured system but probe/off-win32 degraded → browser (honest banner). */
  const systemConfigDegraded =
    configuredEngine === "system" &&
    !systemFallbackRef.current &&
    engine === "browser"
  const systemDegradedRef = useRef(systemConfigDegraded)
  systemDegradedRef.current = systemConfigDegraded
  const fallbackRef = useRef(localFallbackActive)
  fallbackRef.current = localFallbackActive

  const browserSupport = detectSpeechRecognition(
    typeof globalThis !== "undefined" ? (globalThis as any) : {},
  )
  const localMediaSupport = detectLocalMediaCapture(
    typeof globalThis !== "undefined" ? (globalThis as any) : {},
  )

  const supported =
    engine === "browser" ? browserSupport.ok : localMediaSupport.ok

  const [session, setSession] = useState<VoiceSessionState>(() =>
    initialVoiceSession(supported),
  )
  // Authoritative synchronous SM mirror — NEVER overwritten during render and NEVER
  // mutated inside deferred React 18 state updaters (`R35-P0-04`).
  const sessionRef = useRef(session)
  const applySession = useCallback(
    (
      event: Parameters<typeof reduceVoiceSession>[1],
    ): { prev: VoiceSessionState; next: VoiceSessionState } => {
      const prev = sessionRef.current
      const next = reduceVoiceSession(prev, event)
      sessionRef.current = next
      setSession(next)
      return { prev, next }
    },
    [],
  )
  const adapterRef = useRef<SpeechAdapter | null>(null)
  const suppressAdapterAbortCallbackRef = useRef(false)
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const softTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const refineTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const threadRef = useRef(opts.threadId)
  const grantedVoice = useRef(opts.desktopVoiceSession)
  const optsRef = useRef(opts)
  optsRef.current = opts
  const engineRef = useRef(engine)
  engineRef.current = engine
  /**
   * Engine pinned for the adapter lifecycle. While a session is active
   * (not idle/unsupported/error), a fallback flip (e.g. a model download
   * completing mid-dictation) must NOT rebuild the adapter — that would
   * destroy the in-flight session. Follow `engine` only when idle.
   */
  const holdSessionRef = useRef(false)
  const savedModeRef = useRef<VoiceDictationMode | null>(null)
  const holdEpochRef = useRef(0)
  const holdStartEpochRef = useRef(0)
  const defaultHoldGestureSeqRef = useRef(0)
  const hookViewIdRef = useRef(`vh-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`)
  const lastStartAttemptResultRef = useRef<"idle" | "pending" | "started" | "rejected" | "error">("idle")
  const activeDesktopParentRef = useRef<string | null>(null)
  const activeSegmentedDesktopParentRef = useRef<string | null>(null)
  const nativeClassicStartSentRef = useRef(false)
  const activeSessionModeRef = useRef<VoiceDictationMode>("classic")
  const activeHoldGestureRef = useRef<{
    gestureId: number
    startGen: number
    ownerEpoch: number | null
    onHoldUnstartedCancel?: (gestureId: number) => void
    onHoldSuperseded?: (gestureId: number) => void
  } | null>(null)
  const pendingSystemRestartRef = useRef<{
    threadId: string | null
    gestureId: number | null
    holdEpoch: number
    destination: "composer" | "page"
    pageTarget?: VoicePageTarget
    claimTargetToken?: string
    viewId?: string
  } | null>(null)

  const restoreModeAfterHold = useCallback(() => {
    holdSessionRef.current = false
    activeHoldGestureRef.current = null
    savedModeRef.current = null
    modeRef.current =
      optsRef.current.dictationMode === "continuous" ? "continuous" : "classic"
  }, [])

  const settleActiveSegmentedDesktopParent = useCallback(() => {
    const parentId =
      activeSegmentedDesktopParentRef.current ??
      (!nativeClassicStartSentRef.current ? activeDesktopParentRef.current : null)
    activeSegmentedDesktopParentRef.current = null
    activeDesktopParentRef.current = null
    nativeClassicStartSentRef.current = false
    if (!parentId) return
    try {
      sendViaRuntime({
        type: "voice.dictation.hold_state",
        v: 1,
        sessionId: parentId,
        active: false,
        finished: true,
      })
    } catch {
      /* the connection also retires its outstanding grant */
    }
  }, [])

  const sessionActive =
    session.phase !== "idle" &&
    session.phase !== "unsupported" &&
    session.phase !== "error"
  const adapterEngineRef = useRef(engine)
  if (!sessionActive) adapterEngineRef.current = engine
  const adapterEngine = adapterEngineRef.current
  const adapterSupported =
    adapterEngine === "browser" ? browserSupport.ok : localMediaSupport.ok
  const modeRef = useRef<VoiceDictationMode>(
    opts.dictationMode === "continuous" ? "continuous" : "classic",
  )
  // Pin effective recording mode until the owned session / hold settles so
  // mid-hold rerenders never reset forced continuous mode back to classic (`R36-P1-03`).
  if (!holdSessionRef.current && !sessionActive) {
    modeRef.current =
      opts.dictationMode === "continuous" ? "continuous" : "classic"
  }
  /** Wall-clock when current listen session entered starting/listening (UI timer). */
  const listenStartRef = useRef<number | null>(null)
  const maxListenMsRef = useRef(VOICE_MAX_LISTEN_MS)
  const [listenTick, setListenTick] = useState(0)

  const clearRefineTimer = () => {
    if (refineTimerRef.current) {
      clearTimeout(refineTimerRef.current)
      refineTimerRef.current = null
    }
  }

  const clearTimer = () => {
    if (timerRef.current) {
      clearTimeout(timerRef.current)
      timerRef.current = null
    }
    if (softTimerRef.current) {
      clearTimeout(softTimerRef.current)
      softTimerRef.current = null
    }
    clearRefineTimer()
  }

  // Drive remaining-time badge while capturing (or continuous local segment processing).
  useEffect(() => {
    const ph = session.phase
    const contProcessing =
      modeRef.current === "continuous" && ph === "processing"
    if (ph === "starting" || ph === "listening" || contProcessing) {
      if (listenStartRef.current == null) listenStartRef.current = Date.now()
      const id = setInterval(() => setListenTick((n) => n + 1), 250)
      return () => clearInterval(id)
    }
    // Keep wall clock through continuous segment gaps (processing) only when continuous.
    if (ph !== "processing") {
      listenStartRef.current = null
    }
    return undefined
  }, [session.phase])

  const refineGenCounter = useRef(0)
  const postprocessedRef = useRef(false)
  // Immutable start-generation token invalidated on release, abort, thread switch,
  // capture-gate revocation, or supersession so a delayed async mic-permission reply
  // can NEVER hijack a newer dictation session (`R34-P0-01`, `R35-P0-01`).
  const pendingStartGenRef = useRef(0)
  // Synchronously revocable active refinement descriptor set BEFORE issuing
  // `voice.refine.request` so Stop / thread-switch / send-failure never races with
  // deferred React 18 state updates (`R35-P0-04`).
  const activeRefineRef = useRef<{
    gen: number
    epoch: number
    sessionId: string
    owner: string | null
    destination: "composer" | "page"
    rawSnapshot: string
    baseText: string
    provenance: VoiceDraftProvenance | null
    pageTarget?: VoicePageTarget
    draftRevision: number | null
    pendingUnrenderedDraft: string | null
  } | null>(null)
  // Bind recording session owner, destination, page target & provenance AT accepted
  // listen start so rejected starts, thread switches, cancellations, mid-recording edits,
  // and deferred finalization can NEVER cross destination or thread boundaries
  // (`R32-P0-01`, `R33-P0-01`, `R33-P0-02`, `R34-P0-03`, `R34-P1-03`, `R35-P1-02`).
  const ownerEpochRef = useRef(0)
  // Synchronous render-time session & thread fence (`R48-P1-03`): if `desktopVoiceSession`
  // or `threadId` changes during render BEFORE passive `useEffect` flushes, immediately
  // invalidate any pending async mic permission, microtask finalization, or in-flight
  // refinement from the superseded session/thread so callbacks arriving between render and
  // effect flush can NEVER open the mic or mutate state under the new session/thread!
  const renderDesktopSessionRef = useRef(opts.desktopVoiceSession)
  const renderThreadIdRef = useRef(opts.threadId)
  if (
    renderDesktopSessionRef.current !== opts.desktopVoiceSession ||
    renderThreadIdRef.current !== opts.threadId
  ) {
    const sessionChanged = renderDesktopSessionRef.current !== opts.desktopVoiceSession
    renderDesktopSessionRef.current = opts.desktopVoiceSession
    renderThreadIdRef.current = opts.threadId
    pendingStartGenRef.current += 1
    ownerEpochRef.current += 1
    if (sessionChanged) {
      restoreModeAfterHold()
    }
  }
  const activeSessionOwnerRef = useRef<{
    epoch: number
    owner: string | null
    provenance: VoiceDraftProvenance | null
    destination: "composer" | "page"
    pageTarget?: VoicePageTarget
    claimTargetToken?: string
    viewId?: string
    wasHold: boolean
    effectiveBase: string
    baseFinalsOffset: number
    lastWrittenText: string
    pendingUnrenderedDraft: string | null
    lastWrittenRevision: number | null
    flushedFinals: number
  } | null>(null)

  const detectComposerUserEdit = (
    bound: NonNullable<typeof activeSessionOwnerRef.current>,
    liveDraft: string | undefined,
    liveRev: number | null,
  ): boolean => {
    if (liveRev != null && bound.lastWrittenRevision != null) {
      if (liveRev !== bound.lastWrittenRevision) return true
      // Revision unchanged: tolerate render-lagged draft equal to the pre-write value
      // observed immediately after our own voice write (`R35-P1-02`), while still catching
      // external callers whose `getDraftRevision` does not bump on direct text edits.
      return (
        liveDraft != null &&
        liveDraft !== bound.lastWrittenText &&
        liveDraft !== bound.pendingUnrenderedDraft
      )
    }
    return (
      liveDraft != null &&
      liveDraft !== bound.lastWrittenText &&
      liveDraft !== bound.pendingUnrenderedDraft
    )
  }

  const sendRefineAbortBestEffort = useCallback((sid: string, gen: number) => {
    if (!sid) return
    try {
      sendViaRuntime({
        type: "voice.refine.abort",
        v: 1,
        sessionId: sid,
        refineGen: gen,
      })
    } catch {
      /* */
    }
  }, [])

  const retractFlushedComposerFinals = useCallback(
    (priorBound: typeof activeSessionOwnerRef.current) => {
      if (
        !priorBound ||
        priorBound.destination !== "composer" ||
        priorBound.flushedFinals <= 0 ||
        sessionRef.current.committed ||
        sessionRef.current.phase === "refining"
      ) {
        return
      }
      priorBound.flushedFinals = 0
      const liveThread = optsRef.current.threadId ?? null
      if (liveThread === priorBound.owner) {
        const liveDraft = optsRef.current.getCurrentDraft?.("composer")
        const liveRev = optsRef.current.getDraftRevision?.() ?? null
        if (!detectComposerUserEdit(priorBound, liveDraft, liveRev)) {
          optsRef.current.onDraft(priorBound.effectiveBase, {
            owner: priorBound.owner,
            destination: "composer",
            finalCommit: false,
            ...(priorBound.provenance ? { provenance: priorBound.provenance } : {}),
          })
        }
        return
      }
      // Cross-thread switch A -> B: retract A's speculative flushed finals in its
      // original DraftStore bucket without touching newly active thread B (`R37-P1-03`).
      optsRef.current.retractOwnerDraft?.(
        priorBound.owner,
        priorBound.effectiveBase,
        priorBound.lastWrittenText,
        priorBound.provenance,
      )
    },
    [],
  )

  const dispatchEv = useCallback(
    (event: Parameters<typeof reduceVoiceSession>[1]) => {
      const priorBound = activeSessionOwnerRef.current
      const isHardCancel =
        event.type === "THREAD_SWITCH" ||
        event.type === "CHAT_ABORT" ||
        event.type === "EXTERNAL_CANCEL" ||
        event.type === "UNMOUNT"
      const isHardEngineError = event.type === "ENGINE_ERROR" && event.code !== "no-speech"

      if (isHardCancel || isHardEngineError) {
        // Retract voice-owned speculative finals already flushed to the composer
        // before commit while strictly preserving any subsequent genuine user edit (`R36-P1-01`, `R37-P1-03`).
        retractFlushedComposerFinals(priorBound)
        // Cancel any in-flight remote refinement when unmounting/switching/aborting (`R36-P1-02`).
        if (isHardCancel && activeRefineRef.current) {
          sendRefineAbortBestEffort(activeRefineRef.current.sessionId, activeRefineRef.current.gen)
        }
        if (isHardCancel) {
          pendingStartGenRef.current += 1
          pendingSystemRestartRef.current = null
        }
        settleActiveSegmentedDesktopParent()
        // Synchronously fence any queued ENGINE_RESULT / ENGINE_END microtasks on
        // engine abort, hard error, or hard cancellation (`R35-P0-02`).
        ownerEpochRef.current += 1
        activeSessionOwnerRef.current = null
        activeRefineRef.current = null
        clearRefineTimer()
      }
      const bound = activeSessionOwnerRef.current
      const { prev, next } = applySession(event)
      // Defense in depth: whenever UI enters terminal `error` from outside the
      // adapter's own terminal error teardown, forcibly abort any live capture handle (`R37-P0-02`).
      if (isHardEngineError && next.phase === "error" && !suppressAdapterAbortCallbackRef.current) {
        clearTimer()
        suppressAdapterAbortCallbackRef.current = true
        try {
          adapterRef.current?.abort()
        } finally {
          suppressAdapterAbortCallbackRef.current = false
        }
      }

      if (event.type === "ENGINE_RESULT" && event.postprocessed === true) {
        postprocessedRef.current = true
      }
      if (event.type === "ENGINE_START" || event.type === "CHAT_ABORT") {
        postprocessedRef.current = false
      }

      // Continuous local STT: flush each *new* final into draft so processing-gap
      // UI does not fall back to stale `text`. Only when reducer accepted the chunk
      // (hard aborts leave finals unchanged — dual-review nit) AND the bound
      // recording session owner still matches the active thread (`R32-P0-01`, `R34-P1-03`, `R35-P0-02`, `R35-P1-02`).
      if (
        event.type === "ENGINE_RESULT" &&
        event.finalChunk &&
        event.finalChunk.length > 0 &&
        !next.committed &&
        next.finals.length > prev.finals.length
      ) {
        const finalsSnapshot = [...next.finals]
        const pp = postprocessedRef.current
        queueMicrotask(() => {
          const liveOpts = optsRef.current
          if (
            !bound ||
            ownerEpochRef.current !== bound.epoch ||
            activeSessionOwnerRef.current?.epoch !== bound.epoch ||
            (liveOpts.threadId ?? null) !== bound.owner
          ) {
            return
          }
          const newFinals = finalsSnapshot.slice(bound.flushedFinals)
          if (newFinals.length === 0) return
          let liveProvenance = bound.provenance
          if (bound.destination === "composer") {
            const liveDraft = liveOpts.getCurrentDraft?.("composer")
            const liveRev = liveOpts.getDraftRevision?.() ?? null
            const userEdited = detectComposerUserEdit(bound, liveDraft, liveRev)
            if (userEdited && liveDraft != null) {
              bound.effectiveBase = liveDraft
              bound.baseFinalsOffset = bound.flushedFinals
            }
            const curProv = liveOpts.getDraftProvenance?.("composer")
            if (curProv && curProv.owner === bound.owner) {
              const mergedTaints =
                (bound.provenance?.sourceTaints ?? 0) | (curProv.provenance.sourceTaints ?? 0)
              liveProvenance = {
                ...(bound.provenance?.privateMaterial || curProv.provenance.privateMaterial
                  ? { privateMaterial: true }
                  : {}),
                ...(mergedTaints > 0 ? { sourceTaints: mergedTaints } : {}),
                ...(curProv.provenance.threadRefs?.length
                  ? { threadRefs: curProv.provenance.threadRefs }
                  : {}),
              }
            }
          }
          const partial = mergeFinalTranscript(
            bound.effectiveBase,
            finalsSnapshot.slice(bound.baseFinalsOffset),
          )
          liveOpts.onDraft(partial, {
            postprocessed: pp,
            owner: bound.owner,
            destination: bound.destination,
            finalCommit: false,
            ...(bound.destination === "composer" && liveProvenance ? { provenance: liveProvenance } : {}),
            ...(bound.destination === "page" && bound.pageTarget ? { pageTarget: bound.pageTarget } : {}),
          })
          bound.lastWrittenText = partial
          if (bound.destination === "composer") {
            const postWriteDraft = liveOpts.getCurrentDraft?.("composer")
            bound.pendingUnrenderedDraft =
              postWriteDraft != null && postWriteDraft !== partial ? postWriteDraft : null
            bound.lastWrittenRevision = liveOpts.getDraftRevision?.() ?? null
          }
          bound.flushedFinals = finalsSnapshot.length
        })
      }

      // Side effects after ENGINE_END commit — raw-first, then optional refine.
      // Owner, destination, page target, and provenance were captured at accepted listen start (`bound`),
      // NOT inside this deferred callback (`R32-P0-01`, `R33-P0-01`, `R33-P0-02`, `R34-P0-02`, `R34-P1-01`, `R35-P0-04`, `R35-P1-02`).
      if (
        event.type === "ENGINE_END" &&
        next.committed &&
        next.finals.length > 0 &&
        !isEmptyFinals(next.finals)
      ) {
        const finalsSnapshot = [...next.finals]
        const baseSnapshot = next.baseText
        const committedSid = next.sessionId
        const pp = postprocessedRef.current
        postprocessedRef.current = false
        queueMicrotask(() => {
          const liveOpts = optsRef.current
          if (
            !bound ||
            ownerEpochRef.current !== bound.epoch ||
            activeSessionOwnerRef.current?.epoch !== bound.epoch ||
            (liveOpts.threadId ?? null) !== bound.owner
          ) {
            // Stale finalization callback: NEVER dispatch `THREAD_SWITCH` onto a
            // replacement session (`R34-P1-01`). Simply drop the stale callback.
            return
          }
          let liveProvenance = bound.provenance
          let userEdited = false
          if (bound.destination === "composer") {
            const liveDraft = liveOpts.getCurrentDraft?.("composer")
            const liveRev = liveOpts.getDraftRevision?.() ?? null
            userEdited = detectComposerUserEdit(bound, liveDraft, liveRev)
            if (userEdited && liveDraft != null) {
              bound.effectiveBase = liveDraft
              bound.baseFinalsOffset = bound.flushedFinals
            }
            const curProv = liveOpts.getDraftProvenance?.("composer")
            if (curProv && curProv.owner === bound.owner) {
              const mergedTaints =
                (bound.provenance?.sourceTaints ?? 0) | (curProv.provenance.sourceTaints ?? 0)
              liveProvenance = {
                ...(bound.provenance?.privateMaterial || curProv.provenance.privateMaterial
                  ? { privateMaterial: true }
                  : {}),
                ...(mergedTaints > 0 ? { sourceTaints: mergedTaints } : {}),
                ...(curProv.provenance.threadRefs?.length
                  ? { threadRefs: curProv.provenance.threadRefs }
                  : {}),
              }
            }
          }
          const activeFinals = finalsSnapshot.slice(bound.baseFinalsOffset)
          const effectiveBase = bound.destination === "composer" ? bound.effectiveBase : baseSnapshot
          // If the user replaced/edited the composer after all recognized finals were already
          // flushed, no dictated span remains — preserve the user's draft and skip refine (`R35-P1-02`).
          if (bound.destination === "composer" && userEdited && activeFinals.length === 0) {
            activeSessionOwnerRef.current = null
            bound.flushedFinals = finalsSnapshot.length
            return
          }
          const merged =
            activeFinals.length > 0
              ? mergeFinalTranscript(effectiveBase, activeFinals)
              : effectiveBase
          // Refine ONLY the remaining dictated utterance — NEVER submit existing composer text (`R35-P1-02`).
          const voiceOnly = mergeFinalTranscript("", activeFinals).trim()
          const wantRefine =
            voiceOnly.length > 0 &&
            externalShouldRefine(liveOpts.asrRefinerEnabled === true, voiceOnly) &&
            liveOpts.privacyAckV3 === true &&
            liveOpts.companionConnected === true
          const sid = committedSid || `refine-${refineGenCounter.current + 1}`
          if (!wantRefine) {
            activeSessionOwnerRef.current = null
          }
          liveOpts.onDraft(merged, {
            postprocessed: pp,
            owner: bound.owner,
            destination: bound.destination,
            finalCommit: !wantRefine,
            sessionId: sid,
            ...(bound.destination === "composer" && liveProvenance ? { provenance: liveProvenance } : {}),
            ...(bound.destination === "page" && bound.pageTarget ? { pageTarget: bound.pageTarget } : {}),
          })
          bound.lastWrittenText = merged
          let pendingUnrenderedDraft: string | null = null
          if (bound.destination === "composer") {
            const postWriteDraft = liveOpts.getCurrentDraft?.("composer")
            pendingUnrenderedDraft =
              postWriteDraft != null && postWriteDraft !== merged ? postWriteDraft : null
            bound.pendingUnrenderedDraft = pendingUnrenderedDraft
            bound.lastWrittenRevision = liveOpts.getDraftRevision?.() ?? null
          }
          bound.flushedFinals = finalsSnapshot.length
          if (!wantRefine) return
          // Abort/ownership re-check right before entering refine.
          if (
            ownerEpochRef.current !== bound.epoch ||
            activeSessionOwnerRef.current?.epoch !== bound.epoch ||
            (optsRef.current.threadId ?? null) !== bound.owner
          ) {
            return
          }
          refineGenCounter.current += 1
          const gen = refineGenCounter.current
          const refineSid = committedSid || `refine-${gen}`
          const postCommitRev = bound.destination === "composer" ? (optsRef.current.getDraftRevision?.() ?? null) : null
          // Establish synchronous revocable refinement state BEFORE sending the runtime request
          // so Stop / thread-switch / sync send-failure never races with React 18 batching (`R35-P0-04`).
          const { next: refined } = applySession({
            type: "START_REFINE",
            refineGen: gen,
            sessionId: refineSid,
            rawSnapshot: merged,
            owner: bound.owner,
            provenance: bound.destination === "composer" ? liveProvenance : null,
            destination: bound.destination,
            pageTarget: bound.destination === "page" ? (bound.pageTarget ?? null) : null,
            baseText: effectiveBase,
            draftRevision: postCommitRev,
          })
          if (refined.phase !== "refining" || refined.refineGen !== gen) {
            activeSessionOwnerRef.current = null
            return
          }
          activeRefineRef.current = {
            gen,
            epoch: bound.epoch,
            sessionId: refineSid,
            owner: bound.owner,
            destination: bound.destination,
            rawSnapshot: merged,
            baseText: effectiveBase,
            provenance: bound.destination === "composer" ? liveProvenance : null,
            pageTarget: bound.destination === "page" ? bound.pageTarget : undefined,
            draftRevision: postCommitRev,
            pendingUnrenderedDraft,
          }
          let refineSettled = false
          const settleRefineFailure = (code: "send_failed" | "infer_timeout", message: string) => {
            if (refineSettled) return
            const active = activeRefineRef.current
            const cur = sessionRef.current
            if (
              !active ||
              active.gen !== gen ||
              active.epoch !== bound.epoch ||
              ownerEpochRef.current !== bound.epoch ||
              active.sessionId !== refineSid ||
              activeSessionOwnerRef.current?.epoch !== bound.epoch ||
              cur.phase !== "refining" ||
              cur.refineGen !== gen ||
              cur.sessionId !== refineSid
            ) {
              return
            }
            refineSettled = true
            activeRefineRef.current = null
            clearRefineTimer()
            const dest = active.destination
            const snap = active.rawSnapshot
            const owner = active.owner
            const pageTarget = active.pageTarget
            applySession({
              type: "REFINE_FAIL",
              refineGen: gen,
              code,
              message,
            })
            activeSessionOwnerRef.current = null
            if (
              dest === "page" &&
              snap &&
              (optsRef.current.threadId ?? null) === owner
            ) {
              optsRef.current.onDraft(snap, {
                postprocessed: pp,
                owner,
                destination: "page",
                finalCommit: true,
                sessionId: refineSid,
                ...(pageTarget ? { pageTarget } : {}),
              })
            }
          }
          clearRefineTimer()
          refineTimerRef.current = setTimeout(() => {
            refineTimerRef.current = null
            settleRefineFailure("infer_timeout", "纠错超时，已填入识别原文")
          }, VOICE_REFINE_TIMEOUT_MS)
          sendRefineViaRuntime(
            {
              type: "voice.refine.request",
              v: 1,
              sessionId: refineSid,
              refineGen: gen,
              text: voiceOnly,
            },
            () => settleRefineFailure("send_failed", "纠错请求发送失败，已填入识别原文"),
          )
        })
      }
    },
    [applySession],
  )

  // Subscribe to refine results (and local STT messages when engine=local also uses this path for refine)
  useEffect(() => {
    return subscribeRuntime((msg: any) => {
      const t = msg?.type
      if (t === "voice.refine.result") {
        const gen = msg.refineGen
        const text = typeof msg.text === "string" ? msg.text : ""
        const active = activeRefineRef.current
        const cur = sessionRef.current
        if (
          !active ||
          active.gen !== gen ||
          msg.sessionId !== active.sessionId ||
          ownerEpochRef.current !== active.epoch ||
          activeSessionOwnerRef.current?.epoch !== active.epoch ||
          cur.phase !== "refining" ||
          cur.refineGen !== gen ||
          msg.sessionId !== cur.sessionId
        ) {
          return
        }
        clearRefineTimer()
        activeRefineRef.current = null
        // Reject refine reply if thread ownership changed (`R31-P0-01`).
        if (active.owner !== (optsRef.current.threadId ?? null)) {
          activeSessionOwnerRef.current = null
          applySession({ type: "THREAD_SWITCH" })
          return
        }
        const rawSnap = active.rawSnapshot || ""
        const base = active.baseText ?? ""
        const dest = active.destination
        const pageTarget = active.pageTarget
        // Dirty check: user edited draft text OR dismissed/modified threadRefs while refining (`R34-P1-03`, `R35-P1-02`).
        const draftNow = optsRef.current.getCurrentDraft?.(dest)
        const revNow = dest === "composer" ? (optsRef.current.getDraftRevision?.() ?? null) : null
        const revisionDirty =
          dest === "composer" &&
          active.draftRevision != null &&
          revNow != null &&
          revNow !== active.draftRevision
        const draftTextDirty =
          draftNow != null &&
          draftNow !== rawSnap &&
          (dest !== "composer" || draftNow !== active.pendingUnrenderedDraft)
        if (draftTextDirty || revisionDirty) {
          activeSessionOwnerRef.current = null
          applySession({
            type: "REFINE_FAIL",
            refineGen: gen,
            code: "draft_dirty",
            message: "已保留你的编辑；识别原文可还原",
          })
          return
        }
        // Apply: `voice.refine.request` sends ONLY the dictated voice span (`voiceOnly`),
        // never `base`, so ALWAYS merge `base` + refined `text` via `mergeFinalTranscript`
        // (avoiding prefix-overlap truncation like `I` + `Iceland` -> `Iceland`, `R33-P2-03`).
        const refinedFull = !base ? text : mergeFinalTranscript(base, [text])
        activeSessionOwnerRef.current = null
        optsRef.current.onDraft(refinedFull, {
          ...(dest === "composer" && active.provenance ? { provenance: active.provenance } : {}),
          owner: active.owner,
          destination: dest,
          finalCommit: true,
          sessionId: active.sessionId || undefined,
          ...(dest === "page" && pageTarget ? { pageTarget } : {}),
        })
        applySession({
          type: "REFINE_OK",
          refineGen: gen,
          text: refinedFull,
          unchanged: msg.unchanged === true,
        })
        return
      }
      if (t === "voice.refine.error" || t === "voice.refine.aborted") {
        const gen = msg.refineGen
        const active = activeRefineRef.current
        const cur = sessionRef.current
        if (
          !active ||
          msg.sessionId !== active.sessionId ||
          ownerEpochRef.current !== active.epoch ||
          activeSessionOwnerRef.current?.epoch !== active.epoch ||
          cur.phase !== "refining" ||
          msg.sessionId !== cur.sessionId
        ) {
          return
        }
        if (gen != null && active.gen !== gen) return
        clearRefineTimer()
        activeRefineRef.current = null
        const dest = active.destination
        const snap = active.rawSnapshot
        const owner = active.owner
        const pageTarget = active.pageTarget
        const sid = active.sessionId || undefined
        applySession({
          type: "REFINE_FAIL",
          refineGen: gen ?? active.gen,
          code: msg.code || "refine_fail",
          message:
            t === "voice.refine.aborted" || msg.code === "aborted"
              ? "已取消纠错，保留识别原文"
              : msg.code === "infer_timeout"
                ? "纠错超时，已填入识别原文"
                : msg.message || "纠错失败，已填入识别原文",
        })
        activeSessionOwnerRef.current = null
        if (
          dest === "page" &&
          snap &&
          (optsRef.current.threadId ?? null) === owner
        ) {
          optsRef.current.onDraft(snap, {
            owner,
            destination: "page",
            finalCommit: true,
            sessionId: sid,
            ...(pageTarget ? { pageTarget } : {}),
          })
        }
      }
    })
  }, [applySession])

  /**
   * #259: browser session died with a network-class error on win32 and the
   * system probe is green → mark the sticky escalation. If privacy v2 is
   * already acked, auto-restart on the system engine (banner shows on begin);
   * otherwise pop the v2 sheet once — never run system without the ack.
   */
  const [pendingSystemRestart, setPendingSystemRestart] = useState(false)
  const toggleRef = useRef<
    ((extra?: {
      privacyAck?: boolean
      privacyAckV2?: boolean
      privacyAckV3?: boolean
      destination?: "composer" | "page"
      pageTarget?: VoicePageTarget
      gestureId?: number
      viewId?: string
    }) => void) | null
  >(null)

  // Rebuild adapter when the pinned engine / support changes (never mid-session)
  useEffect(() => {
    if (!adapterSupported) {
      const next = initialVoiceSession(false)
      sessionRef.current = next
      setSession(next)
      adapterRef.current?.destroy()
      adapterRef.current = null
      return
    }

    const handlers = {
      onStart: () => dispatchEv({ type: "ENGINE_START" }),
      onResult: ({
        interim,
        finalChunk,
        postprocessed,
      }: {
        interim: string
        finalChunk: string
        postprocessed?: boolean
      }) =>
        dispatchEv({
          type: "ENGINE_RESULT",
          interim,
          finalChunk: finalChunk || undefined,
          ...(postprocessed === true ? { postprocessed: true } : {}),
        }),
      onSoftSegmentError: (code: string, opts?: { partialStop?: boolean }) => {
        // Non-terminal recoverable continuous-segment error: surface hint while
        // keeping capture owner, accumulated finals, and listening state alive (`R37-P0-02`, `R40-P1-05`).
        if (opts?.partialStop) {
          dispatchEv({
            type: "SOFT_CAP_HINT",
            code: "trailing_segment_failed",
            message: "最后一段识别失败，已保留先前识别的文字。",
          })
          return
        }
        dispatchEv({ type: "SOFT_CAP_HINT", message: mapLocalSttError(code).message })
      },
      onSegmentedSessionOpened: (parentSessionId: string) => {
        if (parentSessionId && parentSessionId === activeDesktopParentRef.current) {
          activeSegmentedDesktopParentRef.current = parentSessionId
        }
      },
      onClassicStartSent: (sessionId: string) => {
        if (sessionId && sessionId === activeDesktopParentRef.current) {
          nativeClassicStartSentRef.current = true
        }
      },
      onError: (code: string) => {
        if (suppressAdapterAbortCallbackRef.current) return
        // Adapter's own terminal `onError` is immediately followed by `onEnd() + reset()`,
        // so suppress redundant re-entrant `adapter.abort()` inside `dispatchEv` (which
        // would otherwise emit a spurious `voice.stt.abort` before `voice.stt.start`).
        suppressAdapterAbortCallbackRef.current = true
        try {
          if (adapterEngine === "external") {
            const action = externalEngineErrorAction(code)
            if (action) {
              dispatchEv(action)
              return
            }
          }
          const curSm = sessionRef.current
          const prevOwner = activeSessionOwnerRef.current
          const prevHold = activeHoldGestureRef.current
          const canEscalateSession =
            (curSm.phase === "starting" || curSm.phase === "listening") &&
            curSm.abortReason === null &&
            prevOwner != null &&
            (!prevOwner.wasHold || (holdSessionRef.current && prevHold != null))
          if (
            adapterEngine === "browser" &&
            !systemFallbackRef.current &&
            canEscalateSession &&
            shouldEscalateBrowserToSystem({
              platform: chainPlatformRef.current,
              browserErrorCode: code,
              systemAvailable: systemAvailableRef.current,
            })
          ) {
            // Bind Windows escalation restart to the initiating gesture, destination,
            // and thread so releasing PTT BEFORE OR AFTER network error suppresses restart (`R36-P0-01`, `R37-P1-01`, `R38-P1-01`).
            const escalation = {
              threadId: optsRef.current.threadId ?? null,
              gestureId: prevHold?.gestureId ?? null,
              holdEpoch: holdEpochRef.current,
              destination: prevOwner.destination,
              ...(prevOwner.pageTarget ? { pageTarget: prevOwner.pageTarget } : {}),
              ...(prevOwner.claimTargetToken ? { claimTargetToken: prevOwner.claimTargetToken } : {}),
              ...(prevOwner.viewId ? { viewId: prevOwner.viewId } : {}),
            }
            systemFallbackRef.current = true
            // Honest terminal error for the browser session, then hop.
            dispatchEv({ type: "ENGINE_ERROR", code })
            const o = optsRef.current
            if (o.privacyAckV2 !== true) {
              o.onNeedPrivacyAckV2?.()
              return
            }
            pendingSystemRestartRef.current = escalation
            setPendingSystemRestart(true)
            return
          }
          dispatchEv({ type: "ENGINE_ERROR", code })
        } finally {
          suppressAdapterAbortCallbackRef.current = false
        }
      },
      onEnd: () => {
        if (suppressAdapterAbortCallbackRef.current) return
        clearTimer()
        // Settle the parent grant whenever ANY segmented `-sN` stream ran on the
        // desktop dictation session (classic realtime PCM, 0-chunk stop, or PTT
        // whose UI mode already restored to classic, `R40-P1-07`).
        settleActiveSegmentedDesktopParent()
        dispatchEv({ type: "ENGINE_END" })
      },
      onCaptureStopped: () => {
        // External audio leaves this computer from here on; say so while it travels.
        dispatchEv(
          adapterEngine === "external"
            ? { type: "CAPTURE_STOPPED", message: externalWaitingCopy() }
            : { type: "CAPTURE_STOPPED" },
        )
      },
      onSegmentContinue: () => {
        dispatchEv({ type: "SEGMENT_CONTINUE" })
      },
      onLevel: (level: number) => {
        optsRef.current.onLevel?.(level)
      },
    }

    const modelId =
      optsRef.current.modelId ||
      "medium"

    const adapter = createSttAdapter(adapterEngine, {
      handlers,
      local:
        adapterEngine === "browser"
          ? undefined
          : {
              send: sendViaRuntime,
              onMessage: subscribeRuntime,
              // system sessions carry no whisper model on the wire (#259)
              ...(adapterEngine === "local" ? { modelId } : {}),
              ...(adapterEngine === "external"
                ? {
                    pendingTimeoutMs: (optsRef.current.externalRequestTimeoutMs ?? 180_000) + 10_000,
                    readExternalPrivacyAck: readStoredExternalPrivacyAck,
                  }
                : {}),
            },
    })

    adapterRef.current?.destroy()
    adapterRef.current = adapter

    return () => {
      clearTimer()
      adapter?.destroy()
      adapterRef.current = null
      // Adapter replacement during a Windows browser -> system escalation MUST NOT
      // dispatch `UNMOUNT` and wipe `pendingSystemRestartRef` (`R37-P1-01`).
      if (!pendingSystemRestartRef.current) {
        dispatchEv({ type: "UNMOUNT" })
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- mount per pinned engine/support
  }, [adapterSupported, adapterEngine, dispatchEv])

  // True component unmount unconditionally retires any pending escalation restart
  // and aborts active refinement/capture (`R37-P1-01`).
  useEffect(() => {
    return () => {
      dispatchEv({ type: "UNMOUNT" })
    }
  }, [dispatchEv])

  // #259: escalate-restart after the engine flip re-renders (adapter above is
  // rebuilt first — declaration order — so toggle() starts on the system adapter).
  // Strictly validate initiating gesture, hold epoch, thread, and live eligibility
  // so a released hold NEVER opens the microphone (`R36-P0-01` Trace B, `R37-P1-01`).
  useEffect(() => {
    if (!pendingSystemRestart) return
    setPendingSystemRestart(false)
    const req = pendingSystemRestartRef.current
    pendingSystemRestartRef.current = null
    if (!req) return
    if (engineRef.current !== "system") return
    if (!optsRef.current.enabled || !optsRef.current.allowStart) return
    if ((optsRef.current.threadId ?? null) !== req.threadId) return
    if (req.gestureId !== null) {
      if (
        !holdSessionRef.current ||
        activeHoldGestureRef.current?.gestureId !== req.gestureId ||
        holdEpochRef.current !== req.holdEpoch
      ) {
        return
      }
      const beforeGen = pendingStartGenRef.current
      toggleRef.current?.({
        destination: req.destination,
        ...(req.pageTarget ? { pageTarget: req.pageTarget } : {}),
        ...(req.claimTargetToken ? { claimTargetToken: req.claimTargetToken } : {}),
        ...(req.viewId ? { viewId: req.viewId } : {}),
        gestureId: req.gestureId,
      })
      const nextGen = pendingStartGenRef.current
      if (nextGen !== beforeGen && activeHoldGestureRef.current?.gestureId === req.gestureId) {
        activeHoldGestureRef.current = {
          gestureId: req.gestureId,
          startGen: nextGen,
          ownerEpoch: activeSessionOwnerRef.current?.epoch ?? null,
        }
      }
      return
    }
    toggleRef.current?.({
      destination: req.destination,
      ...(req.pageTarget ? { pageTarget: req.pageTarget } : {}),
      ...(req.claimTargetToken ? { claimTargetToken: req.claimTargetToken } : {}),
      ...(req.viewId ? { viewId: req.viewId } : {}),
    })
  }, [pendingSystemRestart])

  // No local adapter may keep recording, finalizing or applying a
  // correction after a desktop grant changes (including `undefined -> B`, `A -> B`,
  // or `A -> undefined`) or the thread has changed (`R49-P1-05`).
  useEffect(() => {
    const grant = opts.companionConnected ? opts.desktopVoiceSession : undefined
    const priorGrant = grantedVoice.current
    const grantChanged = priorGrant !== grant
    const revoked = Boolean(priorGrant && priorGrant !== grant)
    grantedVoice.current = grant
    if (grantChanged || threadRef.current !== opts.threadId) {
      threadRef.current = opts.threadId
      // Retract any unfinalized speculative flushed composer finals against their
      // original owner BEFORE clearing `activeSessionOwnerRef` (`R37-P1-03`).
      retractFlushedComposerFinals(activeSessionOwnerRef.current)
      pendingStartGenRef.current += 1
      pendingSystemRestartRef.current = null
      ownerEpochRef.current += 1
      activeSessionOwnerRef.current = null
      const activeRef = activeRefineRef.current
      activeRefineRef.current = null
      if (activeRef) {
        sendRefineAbortBestEffort(activeRef.sessionId, activeRef.gen)
      }
      clearRefineTimer()
      // Always release any pending hold gesture so a pending-permission thread switch
      // or first desktop grant (`undefined -> B`) never leaves `holdSessionRef` stuck
      // true (`R35-P0-01`, `R49-P1-05`). If the hold had NOT yet started recording while
      // the SAME desktop session remains alive (thread switch only, NOT a grant transition),
      // notify its settlement callback so the native desktop grant settles once (`R44-P1-03`).
      const prevBoundHold = activeHoldGestureRef.current
      const prevPh = sessionRef.current.phase
      const unstartedHoldCancel =
        holdSessionRef.current &&
        prevBoundHold != null &&
        prevBoundHold.ownerEpoch == null &&
        (prevPh === "idle" || prevPh === "error")
          ? { cb: prevBoundHold.onHoldUnstartedCancel, gid: prevBoundHold.gestureId }
          : null
      restoreModeAfterHold()
      if (unstartedHoldCancel && !grantChanged && !revoked) {
        unstartedHoldCancel.cb?.(unstartedHoldCancel.gid)
      }
      const ph = sessionRef.current.phase
      // Always invalidate lingering voice snapshots and banners on thread switch or
      // grant transition — even in `idle`/`error` — so Thread A's private draft can
      // never be restored into clean Thread B (`R31-P0-01`, `R32-P0-01`, `R49-P1-05`).
      if (
        ph === "refining" ||
        ph === "listening" ||
        ph === "starting" ||
        ph === "stopping" ||
        ph === "processing" ||
        sessionRef.current.rawSnapshot != null ||
        sessionRef.current.banner != null
      ) {
        dispatchEv({ type: "THREAD_SWITCH" })
      }
      if (
        ph === "listening" ||
        ph === "starting" ||
        ph === "stopping" ||
        ph === "processing"
      ) {
        clearTimer()
        // On `undefined -> B`, aborting the prior browser/local adapter must NEVER send
        // desktop settlement or abort messages for replacement session B (`R49-P1-05`).
        adapterRef.current?.abort()
      }
    }
  }, [opts.threadId, opts.companionConnected, opts.desktopVoiceSession, dispatchEv, restoreModeAfterHold, sendRefineAbortBestEffort, retractFlushedComposerFinals])

  // Retire any in-flight permission lookup / pending hold / escalation restart when capture
  // becomes prohibited (e.g. meeting capture activated, thread busy, or voice disabled) (`R35-P0-01`, `R36-P0-01`, `R44-P1-03`).
  useEffect(() => {
    if (opts.allowStart && opts.enabled) return
    pendingStartGenRef.current += 1
    pendingSystemRestartRef.current = null
    const ph = sessionRef.current.phase
    if (holdSessionRef.current && (ph === "idle" || ph === "error")) {
      const bound = activeHoldGestureRef.current
      const unstartedCb =
        bound != null && bound.ownerEpoch == null ? bound.onHoldUnstartedCancel : undefined
      const unstartedGid = bound?.gestureId
      restoreModeAfterHold()
      if (unstartedCb && unstartedGid !== undefined) {
        unstartedCb(unstartedGid)
      }
    }
  }, [opts.allowStart, opts.enabled, restoreModeAfterHold])

  const stopEngine = useCallback((mode: "stop" | "abort") => {
    clearTimer()
    if (mode === "abort") adapterRef.current?.abort()
    else adapterRef.current?.stop()
  }, [])

  /** Gate local start; returns error code or null if OK. */
  const localGateError = useCallback((): string | null => {
    const o = optsRef.current
    if (!o.companionConnected) return "companion_disconnected"
    if (!o.localReady?.model) return "model_missing"
    if (!o.localReady?.binary) return "binary_missing"
    return null
  }, [])

  const toggle = useCallback(
    (extra?: {
      privacyAck?: boolean
      privacyAckV2?: boolean
      privacyAckV3?: boolean
      destination?: "composer" | "page"
      pageTarget?: VoicePageTarget
      claimTargetToken?: string
      gestureId?: number
      viewId?: string
      onHoldClaimed?: (gestureId: number) => void
      onHoldClaimLost?: (gestureId: number) => void
      /** Fired when a claimed hold fails permission or pre-start gates BEFORE recording begins (`R43-P1-03`, `R44-P1-03`). */
      onHoldUnstartedCancel?: (gestureId: number) => void
      /** Fired when an explicit composer click supersedes a pending unstarted hold (`R42-P1-04`, `R44-P1-03`). */
      onHoldSuperseded?: (gestureId: number) => void
      /** Fired once recording actually begins for this hold so settlement transfers to the recording lifecycle (`R44-P1-03`). */
      onHoldStarted?: (gestureId: number) => void
    }) => {
      lastStartAttemptResultRef.current = "rejected"
      const o = optsRef.current
      const s = sessionRef.current
      const eng = engineRef.current
      if (!o.enabled || !supported) return

      // Cancel mid-refine
      if (s.phase === "refining") {
        clearRefineTimer()
        const active = activeRefineRef.current
        activeRefineRef.current = null
        const gen = active?.gen ?? s.refineGen
        const sid = active?.sessionId || s.sessionId || (gen != null ? `refine-${gen}` : "")
        const dest = active?.destination ?? s.rawSnapshotDestination ?? "composer"
        const snap = active?.rawSnapshot ?? s.rawSnapshot
        const owner = active ? active.owner : (s.rawSnapshotOwner ?? null)
        const pageTarget = active?.pageTarget ?? s.rawSnapshotPageTarget ?? undefined
        if (gen != null && sid) {
          sendRefineAbortBestEffort(sid, gen)
        }
        dispatchEv({ type: "CANCEL_REFINE" })
        activeSessionOwnerRef.current = null
        if (dest === "page" && snap && (optsRef.current.threadId ?? null) === owner) {
          optsRef.current.onDraft(snap, {
            owner,
            destination: "page",
            finalCommit: true,
            sessionId: sid || undefined,
            ...(pageTarget ? { pageTarget } : {}),
          })
        }
        return
      }

      // Stop / cancel listen
      if (s.phase === "listening" || s.phase === "starting") {
        if (eng === "local" || eng === "system" || eng === "external") {
          // Keep listening until capture ends → CAPTURE_STOPPED → processing.
          // Do NOT USER_TOGGLE_STOP (would go stopping and block CAPTURE_STOPPED).
          // External: processing is the wait for the service, where the next
          // click stops waiting and the cancel sentence can land (#860 §6.2).
          clearTimer()
          if (eng === "external" && s.banner === CONTINUOUS_LISTEN_HINT) {
            // That hint says a click ends listening. In the wait that follows, a
            // click stops waiting for the text, so the hint must not carry over.
            dispatchEv({ type: "DISMISS_BANNER" })
          }
          stopEngine("stop")
          return
        }
        dispatchEv({ type: "USER_TOGGLE_STOP" })
        stopEngine("stop")
        return
      }

      if (s.phase === "processing") {
        // Continuous local/system: stop gracefully so prior segment finals are kept
        // (USER_TOGGLE_STOP from processing marks committed and drops merge).
        if (
          (modeRef.current === "continuous" || activeSessionModeRef.current === "continuous") &&
          (eng === "local" || eng === "system")
        ) {
          clearTimer()
          stopEngine("stop")
          return
        }
        // Classic: cancel mid-infer
        dispatchEv({ type: "USER_TOGGLE_STOP" })
        stopEngine("abort")
        return
      }

      if (s.phase === "stopping") {
        // Double-tap recovery (browser stuck stopping)
        dispatchEv({ type: "USER_TOGGLE_STOP" })
        stopEngine("abort")
        return
      }

      if (s.phase !== "idle" && s.phase !== "error") return
      if (!o.allowStart) return

      // A direct composer click (`extra?.gestureId === undefined`) supersedes any
      // pending hold gesture waiting on async mic permission so releasing the old
      // hold later cannot cancel this new composer session (`R35-P1-01`, `R42-P1-04`),
      // AND MUST synchronously invalidate `pendingStartGenRef` BEFORE any replacement
      // privacy/pre-start gate can return early so the superseded hold's pending
      // permission can NEVER resolve into `begin()` after takeover fails (`R50-P1-04`)!
      if (extra?.gestureId === undefined && holdSessionRef.current) {
        const superseded = activeHoldGestureRef.current
        pendingStartGenRef.current += 1
        restoreModeAfterHold()
        if (superseded) {
          superseded.onHoldSuperseded?.(superseded.gestureId)
        }
      }

      const mode = modeRef.current
      const target = eng === "external" ? externalRecordingTarget(o.externalState) : undefined
      const externalTargetStillCurrent = () => target !== undefined && engineRef.current === "external" &&
        optsRef.current.companionConnected === true && externalRecordingTarget(optsRef.current.externalState) === target
      // Continuous (browser or local long session) and/or ASR Refiner → privacy v3.
      const continuousMode = mode === "continuous"
      const wantsRefine = o.asrRefinerEnabled === true

      if (eng === "local") {
        // Fail-closed gates — never fall back to browser
        const gate = localGateError()
        if (gate) {
          dispatchEv({ type: "ENGINE_ERROR", code: gate })
          if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
          return
        }
        // Strictly require local/system V2 privacy acknowledgement — NEVER accept
        // browser-only V1 `privacyAck` as V2 consent (`R51-P1-08`).
        const privacyOk = extra?.privacyAckV2 === true || o.privacyAckV2 === true
        if (!privacyOk) {
          if (o.onNeedPrivacyAckV2) o.onNeedPrivacyAckV2()
          else o.onNeedPrivacyAck()
          if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
          return
        }
        if (continuousMode || wantsRefine) {
          const v3 = extra?.privacyAckV3 === true || o.privacyAckV3 === true
          if (!v3) {
            if (o.onNeedPrivacyAckV3) o.onNeedPrivacyAckV3()
            if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
            return
          }
        }
      } else if (eng === "system") {
        // #259: system sessions run through the companion (SAPI helper) — WS
        // connection is the gate; no whisper model/binary, no onLine check
        // (offline is exactly when the system engine must work).
        if (!o.companionConnected) {
          dispatchEv({ type: "ENGINE_ERROR", code: "companion_disconnected" })
          if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
          return
        }
        // Strictly require local/system V2 privacy acknowledgement — NEVER accept
        // browser-only V1 `privacyAck` as V2 consent (`R51-P1-08`).
        const privacyOk = extra?.privacyAckV2 === true || o.privacyAckV2 === true
        if (!privacyOk) {
          if (o.onNeedPrivacyAckV2) o.onNeedPrivacyAckV2()
          else o.onNeedPrivacyAck()
          if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
          return
        }
        if (continuousMode || wantsRefine) {
          const v3 = extra?.privacyAckV3 === true || o.privacyAckV3 === true
          if (!v3) {
            if (o.onNeedPrivacyAckV3) o.onNeedPrivacyAckV3()
            if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
            return
          }
        }
      } else if (eng === "external") {
        if (!o.companionConnected) {
          dispatchEv({ type: "ENGINE_ERROR", code: "companion_disconnected" })
          if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
          return
        }
        if (!target) {
          dispatchEv({ type: "ENGINE_ERROR", code: "external_unconfigured" })
          if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
          return
        }
      } else {
        const privacyOk = extra?.privacyAck === true || o.privacyAck
        if (!privacyOk) {
          o.onNeedPrivacyAck()
          if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
          return
        }
        if (continuousMode || wantsRefine) {
          const v3 = extra?.privacyAckV3 === true || o.privacyAckV3 === true
          if (!v3) {
            // Do not fall back to v1 sheet — that cannot satisfy the v3 gate (dual-review N1).
            if (o.onNeedPrivacyAckV3) o.onNeedPrivacyAckV3()
            if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
            return
          }
        }
        if (typeof navigator !== "undefined" && navigator.onLine === false) {
          dispatchEv({ type: "ENGINE_ERROR", code: "offline" })
          if (extra?.gestureId === undefined) optsRef.current.onUnstartedStartFailed?.()
          return
        }
      }

      // SoT §7.1: if not granted → bootstrap tab (Side Panel often cannot show mic prompt).
      // Capture an immutable start-generation token BEFORE gesture election & permission
      // lookup so a released page PTT or superseded start can NEVER hijack a newer
      // recording (`R34-P0-01`, `R36-P0-01`, `R36-P1-04`).
      pendingStartGenRef.current += 1
      const startGen = pendingStartGenRef.current
      const startThread = o.threadId ?? null
      const startEpoch = ownerEpochRef.current
      const startDesktopSession = o.desktopVoiceSession ?? null
      lastStartAttemptResultRef.current = "pending"

      const proceedWithPermission = () => {
        if (
          pendingStartGenRef.current !== startGen ||
          (optsRef.current.desktopVoiceSession ?? null) !== startDesktopSession
        ) {
          return
        }
        const perms = (navigator as any).permissions
        if (perms?.query) {
          perms
            .query({ name: "microphone" as PermissionName })
            .then((st: PermissionStatus) => {
              if (
                pendingStartGenRef.current !== startGen ||
                (optsRef.current.desktopVoiceSession ?? null) !== startDesktopSession
              ) {
                return
              }
              if (st.state === "granted") {
                begin()
                return
              }
              if (activeHoldGestureRef.current?.startGen === startGen) {
                restoreModeAfterHold()
              }
              // Permission `prompt`/`denied` terminates an unstarted claimed hold definitively;
              // notify caller so a native desktop dictation grant is settled once (`R43-P1-03`, `R46-P1-04`).
              if (extra?.gestureId !== undefined) {
                extra.onHoldUnstartedCancel?.(extra.gestureId)
              } else {
                optsRef.current.onUnstartedStartFailed?.()
              }
              if (
                !optsRef.current.enabled ||
                !optsRef.current.allowStart ||
                (optsRef.current.threadId ?? null) !== startThread ||
                ownerEpochRef.current !== startEpoch
              ) {
                return
              }
              o.onNeedPermissionBootstrap(eng)
              if (st.state === "denied") {
                dispatchEv({ type: "ENGINE_ERROR", code: "not-allowed" })
              }
            })
            .catch(() => {
              if (
                pendingStartGenRef.current !== startGen ||
                (optsRef.current.desktopVoiceSession ?? null) !== startDesktopSession
              ) {
                return
              }
              begin()
            })
        } else {
          begin()
        }
      }

      // Cross-document single-owner election across sidepanel + workspace before opening mic.
      // Election follows the originating page gesture token independently of text destination
      // (so active desktop dictation sessions routed to composer STILL elect one owner, `R36-P1-04`, `R37-P1-04`).
      const claimToken =
        extra?.claimTargetToken?.trim() ||
        (extra?.destination === "page" ? extra.pageTarget?.targetToken?.trim() : "")
      if (
        claimToken &&
        typeof chrome !== "undefined" &&
        chrome.runtime?.sendMessage
      ) {
        let settledClaim = false
        const onClaimReply = (res: any) => {
          if (settledClaim) return
          settledClaim = true
          if (pendingStartGenRef.current !== startGen) return
          // Fail closed: require an affirmative, well-formed election reply before
          // opening mic permission or emitting hold_state (`R38-P1-02`, `R39-P1-03`).
          if (res?.ok !== true || res?.claimed !== true) {
            lastStartAttemptResultRef.current = "rejected"
            const wasLatestPending = pendingStartGenRef.current === startGen
            if (wasLatestPending) {
              pendingStartGenRef.current += 1
            }
            if (activeHoldGestureRef.current?.startGen === startGen) {
              restoreModeAfterHold()
            }
            if (extra?.gestureId !== undefined) {
              extra.onHoldClaimLost?.(extra.gestureId)
            }
            // If this rejected election was the last remaining pending start attempt,
            // settle any still-unsettled superseded desktop hold once (`R47-P1-04`).
            if (wasLatestPending) {
              optsRef.current.onUnstartedStartFailed?.()
            }
            return
          }
          if (extra?.gestureId !== undefined) {
            extra.onHoldClaimed?.(extra.gestureId)
          }
          proceedWithPermission()
        }
        try {
          const maybeClaim = chrome.runtime.sendMessage(
            {
              type: "voice.ptt.claim_gesture",
              targetToken: claimToken,
              viewId: extra?.viewId || hookViewIdRef.current,
            },
            onClaimReply,
          ) as unknown as Promise<any> | undefined
          if (maybeClaim && typeof maybeClaim.then === "function") {
            maybeClaim.then(onClaimReply, () => onClaimReply({ ok: false, claimed: false }))
          }
        } catch {
          onClaimReply({ ok: false, claimed: false })
        }
      } else {
        if (extra?.gestureId !== undefined) {
          extra.onHoldClaimed?.(extra.gestureId)
        }
        proceedWithPermission()
      }

      function begin() {
        // Released, cancelled, or superseded while awaiting async mic permission → abort cleanly (`R34-P0-01`).
        if (pendingStartGenRef.current !== startGen) {
          return
        }
        const liveO = optsRef.current
        // Revalidate live capture eligibility immediately before opening the adapter (`R35-P0-01`).
        if (!liveO.enabled || !liveO.allowStart) {
          lastStartAttemptResultRef.current = "rejected"
          if (activeHoldGestureRef.current?.startGen === startGen) {
            restoreModeAfterHold()
          }
          if (extra?.gestureId !== undefined) extra.onHoldUnstartedCancel?.(extra.gestureId)
          else liveO.onUnstartedStartFailed?.()
          return
        }
        if (sessionRef.current.phase !== "idle" && sessionRef.current.phase !== "error") {
          lastStartAttemptResultRef.current = "rejected"
          if (extra?.gestureId !== undefined) extra.onHoldUnstartedCancel?.(extra.gestureId)
          else liveO.onUnstartedStartFailed?.()
          return
        }
        // Thread switch or desktop-session replacement while awaiting async mic permission → do not start (`R32-P0-01`, `R35-P0-01`, `R48-P1-03`).
        if (
          (liveO.threadId ?? null) !== startThread ||
          ownerEpochRef.current !== startEpoch ||
          (liveO.desktopVoiceSession ?? null) !== startDesktopSession
        ) {
          lastStartAttemptResultRef.current = "rejected"
          if (activeHoldGestureRef.current?.startGen === startGen || holdSessionRef.current) {
            restoreModeAfterHold()
          }
          if ((liveO.desktopVoiceSession ?? null) === startDesktopSession) {
            if (extra?.gestureId !== undefined) extra.onHoldUnstartedCancel?.(extra.gestureId)
            else liveO.onUnstartedStartFailed?.()
          }
          return
        }
        // D2: user released before async permission → do not start orphan classic session
        if (
          holdSessionRef.current &&
          holdStartEpochRef.current !== holdEpochRef.current
        ) {
          lastStartAttemptResultRef.current = "rejected"
          restoreModeAfterHold()
          return
        }
        // Permission lookup may outlive the engine or recipient the user selected.
        if ((eng === "external" || engineRef.current === "external") && !externalTargetStillCurrent()) {
          lastStartAttemptResultRef.current = "error"
          if (activeHoldGestureRef.current?.startGen === startGen) restoreModeAfterHold()
          if (extra?.gestureId !== undefined) extra.onHoldUnstartedCancel?.(extra.gestureId)
          else liveO.onUnstartedStartFailed?.()
          dispatchEv({ type: "ENGINE_ERROR", code: "external_configuration_changed" })
          return
        }
        // Re-check local gates at start time (connection may have dropped).
        if (eng === "local") {
          const gate = localGateError()
          if (gate) {
            lastStartAttemptResultRef.current = "error"
            if (activeHoldGestureRef.current?.startGen === startGen) restoreModeAfterHold()
            if (extra?.gestureId !== undefined) extra.onHoldUnstartedCancel?.(extra.gestureId)
            else liveO.onUnstartedStartFailed?.()
            dispatchEv({ type: "ENGINE_ERROR", code: gate })
            return
          }
        }
        if ((eng === "system" || eng === "external") && !liveO.companionConnected) {
          lastStartAttemptResultRef.current = "error"
          if (activeHoldGestureRef.current?.startGen === startGen) restoreModeAfterHold()
          if (extra?.gestureId !== undefined) extra.onHoldUnstartedCancel?.(extra.gestureId)
          else liveO.onUnstartedStartFailed?.()
          dispatchEv({ type: "ENGINE_ERROR", code: "companion_disconnected" })
          return
        }
        if (!adapterRef.current) {
          lastStartAttemptResultRef.current = "error"
          if (activeHoldGestureRef.current?.startGen === startGen) restoreModeAfterHold()
          if (extra?.gestureId !== undefined) extra.onHoldUnstartedCancel?.(extra.gestureId)
          else liveO.onUnstartedStartFailed?.()
          if (eng === "local") {
            dispatchEv({ type: "ENGINE_ERROR", code: "binary_missing" })
          } else if (eng === "system") {
            dispatchEv({ type: "ENGINE_ERROR", code: "system_unavailable" })
          } else if (eng === "external") {
            dispatchEv({ type: "ENGINE_ERROR", code: "external_unconfigured" })
          }
          return
        }
        lastStartAttemptResultRef.current = "started"

        const dest: "composer" | "page" = extra?.destination === "page" ? "page" : "composer"
        const sid = liveO.desktopVoiceSession || newSessionId()
        activeDesktopParentRef.current =
          liveO.desktopVoiceSession && sid === liveO.desktopVoiceSession ? sid : null
        activeSegmentedDesktopParentRef.current = null
        nativeClassicStartSentRef.current = false
        activeSessionModeRef.current = modeRef.current
        const lang = liveO.language ?? VOICE_DEFAULT_LANG
        const base = dest === "page" ? "" : liveO.getBaseText(dest)
        const captured = dest === "page" ? undefined : liveO.getDraftProvenance?.(dest)
        // Only bind monotonic privacy/taint flags (never snapshot stale `threadRefs`
        // that the user may dismiss while recognition is pending, `R34-P1-03`).
        const taintOnlyProvenance: VoiceDraftProvenance | null =
          dest === "page" || !captured?.provenance
            ? null
            : {
                ...(captured.provenance.privateMaterial ? { privateMaterial: true } : {}),
                ...(captured.provenance.sourceTaints !== undefined
                  ? { sourceTaints: captured.provenance.sourceTaints }
                  : {}),
              }
        ownerEpochRef.current += 1
        activeSessionOwnerRef.current = {
          epoch: ownerEpochRef.current,
          owner: captured ? captured.owner : (liveO.threadId ?? null),
          provenance: taintOnlyProvenance,
          destination: dest,
          ...(dest === "page" && extra?.pageTarget ? { pageTarget: extra.pageTarget } : {}),
          ...(claimToken ? { claimTargetToken: claimToken } : {}),
          viewId: extra?.viewId || hookViewIdRef.current,
          wasHold: extra?.gestureId !== undefined,
          effectiveBase: base,
          baseFinalsOffset: 0,
          lastWrittenText: base,
          pendingUnrenderedDraft: null,
          lastWrittenRevision: dest === "composer" ? (liveO.getDraftRevision?.() ?? null) : null,
          flushedFinals: 0,
        }
        if (activeHoldGestureRef.current && activeHoldGestureRef.current.startGen === startGen) {
          activeHoldGestureRef.current.ownerEpoch = ownerEpochRef.current
        }
        if (extra?.gestureId !== undefined) {
          extra.onHoldStarted?.(extra.gestureId)
        }
        liveO.onSessionStarted?.()
        const modeNow = modeRef.current
        const externalCap = externalRecordCap(o.externalMaxDurationMs, o.externalMaxBytes)
        const maxMs = eng === "external"
          ? externalCap.ms
          : maxListenMsForSession(modeNow, eng)
        maxListenMsRef.current = maxMs
        dispatchEv({ type: "USER_TOGGLE_START", sessionId: sid, baseText: base })
        // Match effective engine precedence (line 308): `systemFallback` supersedes
        // `localFallback` in three-hop local -> browser -> system escalation (`R39-P2-01`).
        if (systemFallbackRef.current) {
          // #259 third hop: visible per-session notice, same pattern as above.
          dispatchEv({
            type: "SOFT_CAP_HINT",
            message: SYSTEM_FALLBACK_BANNER,
            code: "system_fallback",
          })
        } else if (fallbackRef.current) {
          // Visible per-session notice (SOFT_CAP_HINT = non-terminal info chip;
          // applies in starting/listening). Dismissible; cleared on next start.
          dispatchEv({
            type: "SOFT_CAP_HINT",
            message: LOCAL_FALLBACK_BROWSER_BANNER,
            code: "local_fallback",
          })
        } else if (systemDegradedRef.current) {
          // #259: configured system but probe/off-win32 → honest browser notice.
          dispatchEv({
            type: "SOFT_CAP_HINT",
            message: SYSTEM_UNAVAILABLE_BROWSER_BANNER,
            code: "system_unavailable",
          })
        }
        try {
          if (eng === "local") {
            const nearRt = o.realtimeStreaming === true
            adapterRef.current.start({
              lang,
              sessionId: sid,
              modelId: o.modelId || "medium",
              mode: modeNow,
              hardCapMs: maxMs,
              // Shorter windows ≈ near-real-time finals when not streaming.
              segmentMs: nearRt && modeNow === "continuous" ? LOCAL_STT_NEAR_REALTIME_SEGMENT_MS : undefined,
              // M2: progressive hypothesis via PCM stream + partial_request.
              streamPartial: nearRt === true,
            })
          } else if (eng === "system") {
            // #259: same capture mechanics as local; adapter stamps
            // engine:"system" on the wire and forces batch segments.
            adapterRef.current.start({
              lang,
              sessionId: sid,
              mode: modeNow,
              hardCapMs: maxMs,
              streamPartial: false,
            })
          } else if (eng === "external") {
            adapterRef.current.start({
              externalTarget: { identity: o.externalState?.targetIdentity ?? undefined, isCurrent: externalTargetStillCurrent },
              lang,
              sessionId: sid,
              mode: "classic",
              hardCapMs: maxMs,
              streamPartial: false,
            })
          } else {
            adapterRef.current.start({
              lang,
              mode: modeNow,
            })
          }
        } catch {
          lastStartAttemptResultRef.current = "error"
          dispatchEv({ type: "ENGINE_ERROR", code: "not-allowed" })
          return
        }
        clearTimer()
        // Soft cap hint for continuous (browser or local).
        if (modeNow === "continuous") {
          softTimerRef.current = setTimeout(() => {
            softTimerRef.current = null
            const ph = sessionRef.current.phase
            if (ph === "listening" || ph === "starting" || ph === "processing") {
              dispatchEv({
                type: "SOFT_CAP_HINT",
                message: CONTINUOUS_LISTEN_HINT,
              })
            }
          }, VOICE_CONTINUOUS_SOFT_CAP_MS)
        }
        timerRef.current = setTimeout(() => {
          const cont = modeRef.current === "continuous"
          clearTimer()
          if (engineRef.current === "external") {
            dispatchEv({
              type: "SOFT_CAP_HINT",
              message: externalStopNotice({
                committedWavBytes: 44,
                candidatePcmBytes: Math.floor((maxMs * 16_000) / 1000) * 2,
                maxDurationMs: o.externalMaxDurationMs ?? null,
                maxBytes: typeof o.externalMaxBytes === "number" ? o.externalMaxBytes : 8_388_608,
              }),
            })
            stopEngine("stop")
          } else if (engineRef.current === "local" || engineRef.current === "system") {
            // Stop capture → segment finalize (do not TIMEOUT→stopping).
            stopEngine("stop")
          } else {
            dispatchEv({
              type: "TIMEOUT",
              code: cont ? "continuous-timeout" : "timeout",
            })
            stopEngine("stop")
          }
        }, maxMs)
      }
    },
    [dispatchEv, stopEngine, supported, localGateError, restoreModeAfterHold, sendRefineAbortBestEffort],
  )
  toggleRef.current = toggle

  /** Call before chat.abort / Stop button. */
  const abortForChatStop = useCallback(() => {
    // Unconditionally invalidate pending permission starts, active refinement, hold
    // state, escalation restart, AND queued ENGINE_END finalization microtasks even
    // before React commits a queued state update (`R34-P0-01`, `R34-P0-02`, `R35-P0-04`, `R36-P0-01`).
    const s = sessionRef.current
    const ph = s.phase
    retractFlushedComposerFinals(activeSessionOwnerRef.current)
    pendingStartGenRef.current += 1
    pendingSystemRestartRef.current = null
    ownerEpochRef.current += 1
    activeSessionOwnerRef.current = null
    const activeRef = activeRefineRef.current
    activeRefineRef.current = null
    clearRefineTimer()
    restoreModeAfterHold()
    if (activeRef || ph === "refining") {
      const gen = activeRef?.gen ?? s.refineGen
      const sid = activeRef?.sessionId || s.sessionId || (gen != null ? `refine-${gen}` : "")
      if (gen != null && sid) {
        sendRefineAbortBestEffort(sid, gen)
      }
      dispatchEv({ type: "CHAT_ABORT" })
      return
    }
    if (
      ph === "listening" ||
      ph === "starting" ||
      ph === "stopping" ||
      ph === "processing"
    ) {
      dispatchEv({ type: "CHAT_ABORT" })
      stopEngine("abort")
    }
  }, [dispatchEv, stopEngine, restoreModeAfterHold, sendRefineAbortBestEffort])

  /**
   * Discard a recording in progress. Nothing has been uploaded yet, so the
   * adapter reports "aborted" and the engine sentence says no audio was sent.
   */
  const cancelRecording = useCallback(() => {
    const s = sessionRef.current
    if (s.phase !== "starting" && s.phase !== "listening") return
    abortForChatStop()
  }, [abortForChatStop])

  const dismissBanner = useCallback(() => {
    dispatchEv({ type: "DISMISS_BANNER" })
  }, [dispatchEv])

  const clearRawSnapshot = useCallback(() => {
    dispatchEv({ type: "CLEAR_RAW_SNAPSHOT" })
  }, [dispatchEv])

  /** Restore raw STT draft after refine (owner-checked + composer-only + atomic provenance restore, `R31-P0-01`, `R33-P1-01`). */
  const restoreRaw = useCallback(() => {
    const cur = sessionRef.current
    const snap = cur.rawSnapshot
    if (snap == null) return false
    if (cur.rawSnapshotDestination === "page") {
      dispatchEv({ type: "CLEAR_RAW_SNAPSHOT" })
      return false
    }
    const currentOwner = optsRef.current.threadId ?? null
    if (cur.rawSnapshotOwner !== undefined && cur.rawSnapshotOwner !== currentOwner) {
      dispatchEv({ type: "CLEAR_RAW_SNAPSHOT" })
      return false
    }
    optsRef.current.onDraft(snap, {
      ...(cur.rawSnapshotProvenance ? { provenance: cur.rawSnapshotProvenance } : {}),
      owner: currentOwner,
      destination: "composer",
    })
    dispatchEv({ type: "CLEAR_RAW_SNAPSHOT" })
    return true
  }, [dispatchEv])

  const busy =
    session.phase === "listening" ||
    session.phase === "starting" ||
    session.phase === "stopping" ||
    session.phase === "processing" ||
    session.phase === "refining"

  /** Display value: base + finals + interim while live (incl. local segment processing). */
  const liveOverlay = voiceLiveComposerText({
    phase: session.phase,
    abortReason: session.abortReason,
    baseText: session.baseText,
    finals: session.finals,
    interim: session.interim || "",
  })

  // Remaining listen budget for mic chrome (Task 7). listenTick forces re-render.
  void listenTick
  const listenRemainingMs =
    listenStartRef.current != null &&
    (session.phase === "listening" ||
      session.phase === "starting" ||
      (session.phase === "processing" && modeRef.current === "continuous"))
      ? Math.max(
          0,
          maxListenMsRef.current - (Date.now() - listenStartRef.current),
        )
      : null

  // If hold session ends (hard cap / error) without holdStop, restore classic/continuous pref.
  useEffect(() => {
    if (!holdSessionRef.current) return
    // Always consult authoritative synchronous `sessionRef.current.phase` so a
    // Windows escalation restart that transitioned to `starting` earlier in the
    // same commit is never mistaken for terminal `error` (`R37-P1-01`).
    const livePhase = sessionRef.current.phase
    if (livePhase === "idle" || livePhase === "error") {
      // Only release when neither an async permission start nor a scoped Windows
      // escalation restart is still pending for this hold (`R36-P0-01`, `R37-P1-01`).
      const boundHold = activeHoldGestureRef.current
      const pendingRestartForHold =
        boundHold != null && pendingSystemRestartRef.current?.gestureId === boundHold.gestureId
      if ((!boundHold || boundHold.ownerEpoch != null) && !pendingRestartForHold) {
        restoreModeAfterHold()
      }
    }
  }, [session.phase, restoreModeAfterHold])

  const holdStart = useCallback(
    (extra?: {
      privacyAck?: boolean
      privacyAckV2?: boolean
      privacyAckV3?: boolean
      destination?: "composer" | "page"
      pageTarget?: VoicePageTarget
      claimTargetToken?: string
      gestureId?: number
      viewId?: string
      onHoldClaimed?: (gestureId: number) => void
      onHoldClaimLost?: (gestureId: number) => void
      /** Fired when a claimed hold fails permission or pre-start gates BEFORE recording begins (`R43-P1-03`, `R44-P1-03`). */
      onHoldUnstartedCancel?: (gestureId: number) => void
      /** Fired when an explicit composer click supersedes a pending unstarted hold (`R42-P1-04`, `R44-P1-03`). */
      onHoldSuperseded?: (gestureId: number) => void
      /** Fired once recording actually begins for this hold so settlement transfers to the recording lifecycle (`R44-P1-03`). */
      onHoldStarted?: (gestureId: number) => void
    }) => {
      const s = sessionRef.current
      if (s.phase !== "idle" && s.phase !== "error") return false
      if (!optsRef.current.enabled || !optsRef.current.allowStart) return false
      if (holdSessionRef.current) return false
      const gid =
        typeof extra?.gestureId === "number"
          ? extra.gestureId
          : (defaultHoldGestureSeqRef.current -= 1)
      holdEpochRef.current += 1
      holdStartEpochRef.current = holdEpochRef.current
      // Mode must stay continuous until holdStop / natural idle — begin() reads modeRef later.
      savedModeRef.current = modeRef.current
      modeRef.current = "continuous"
      holdSessionRef.current = true
      const beforeGen = pendingStartGenRef.current
      toggle({ ...extra, gestureId: gid })
      const startedGen = pendingStartGenRef.current
      const attempt = lastStartAttemptResultRef.current
      // Retry from an existing `phase === "error"` schedules `attempt === "pending"`
      // while `session.phase` stays `"error"` until permission resolves (`R36-P0-01` Trace A).
      // Reject ONLY when this attempt itself failed/rejected, and ALWAYS invalidate
      // `startedGen` on rejection so no scheduled permission can outlive a rejected hold!
      if (startedGen === beforeGen || attempt === "rejected" || attempt === "error") {
        if (startedGen !== beforeGen && pendingStartGenRef.current === startedGen) {
          pendingStartGenRef.current += 1
        }
        restoreModeAfterHold()
        return false
      }
      activeHoldGestureRef.current = {
        gestureId: gid,
        startGen: startedGen,
        ownerEpoch: activeSessionOwnerRef.current?.epoch ?? null,
        onHoldUnstartedCancel: extra?.onHoldUnstartedCancel,
        onHoldSuperseded: extra?.onHoldSuperseded,
      }
      return true
    },
    [toggle, restoreModeAfterHold],
  )

  const holdStop = useCallback(
    (gestureId?: number) => {
      const boundHold = activeHoldGestureRef.current
      if (!holdSessionRef.current || !boundHold) return false
      if (gestureId !== undefined && boundHold.gestureId !== gestureId) return false
      // Cancel any scoped Windows escalation restart bound to this hold (`R36-P0-01` Trace B).
      if (pendingSystemRestartRef.current?.gestureId === boundHold.gestureId) {
        pendingSystemRestartRef.current = null
      }
      // Only invalidate THIS hold's pending permission generation — never a newer
      // superseding composer request (`R34-P0-01`, `R35-P1-01`).
      const invalidatedLatestPending = pendingStartGenRef.current === boundHold.startGen
      if (invalidatedLatestPending) {
        pendingStartGenRef.current += 1
      }
      holdEpochRef.current += 1
      const s = sessionRef.current
      const ownsRunning =
        boundHold.ownerEpoch != null &&
        activeSessionOwnerRef.current?.epoch === boundHold.ownerEpoch
      if (
        ownsRunning &&
        (s.phase === "listening" ||
          s.phase === "starting" ||
          s.phase === "processing" ||
          s.phase === "stopping" ||
          s.phase === "refining")
      ) {
        toggle()
      }
      restoreModeAfterHold()
      // If releasing this unstarted hold cancelled the last remaining pending start
      // (e.g., an overlapping page hold released before election after superseding an
      // earlier composer click), settle any still-unsettled desktop hold once (`R47-P1-04`).
      if (invalidatedLatestPending && !ownsRunning) {
        optsRef.current.onUnstartedStartFailed?.()
      }
      return true
    },
    [toggle, restoreModeAfterHold],
  )

  const holdAbort = useCallback(
    (gestureId?: number) => {
      const boundHold = activeHoldGestureRef.current
      if (!holdSessionRef.current || !boundHold) return false
      if (gestureId !== undefined && boundHold.gestureId !== gestureId) return false
      if (pendingSystemRestartRef.current?.gestureId === boundHold.gestureId) {
        pendingSystemRestartRef.current = null
      }
      const invalidatedLatestPending = pendingStartGenRef.current === boundHold.startGen
      if (invalidatedLatestPending) {
        pendingStartGenRef.current += 1
      }
      holdEpochRef.current += 1
      const ownsRunning =
        boundHold.ownerEpoch != null &&
        activeSessionOwnerRef.current?.epoch === boundHold.ownerEpoch
      restoreModeAfterHold()
      if (ownsRunning) {
        abortForChatStop()
      } else if (invalidatedLatestPending) {
        optsRef.current.onUnstartedStartFailed?.()
      }
      return true
    },
    [abortForChatStop, restoreModeAfterHold],
  )

  return {
    supported,
    phase: session.phase,
    /** True while mic active or local processing (composer disable / stop-mic). */
    listening: busy,
    processing: session.phase === "processing",
    refining: session.phase === "refining",
    /** Raw STT snapshot available for undo after refine. */
    rawSnapshot: session.rawSnapshot,
    banner: session.banner,
    /** Last ENGINE_ERROR code (for banner CTA routing). */
    errorCode: session.errorCode,
    liveOverlay,
    /** ms left of session hard cap while capturing; null when idle/processing. */
    listenRemainingMs,
    /** Active dictation mode (classic | continuous). */
    dictationMode: modeRef.current,
    sttEngine: engine,
    /** True while a local→browser per-session fallback is in effect (visible banner). */
    localFallbackActive,
    /** #259: True after a browser→system per-session escalation (visible banner). */
    systemFallbackActive: systemFallbackRef.current,
    /** Map a local gate code for external CTA (optional). */
    mapLocalError: mapLocalSttError,
    toggle,
    /** D2 hold-to-talk — stable callbacks; App must not depend on whole `voice` object. */
    holdStart,
    holdStop,
    holdAbort,
    abortForChatStop,
    /** Drop the recording in progress; no audio is uploaded. */
    cancelRecording,
    dismissBanner,
    clearRawSnapshot,
    restoreRaw,
  }
}
