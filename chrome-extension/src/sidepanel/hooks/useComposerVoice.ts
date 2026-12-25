// Composer voice wiring — cut out of App.tsx InputArea in #321 PR-7.
// Pure move: same state, effects, PTT chord, titles, and engine-switch handlers.

import { useCallback, useEffect, useRef, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { useVoiceInput } from "./useVoiceInput"
import { parseHotkeyChord, eventMatchesChord, isPttReleaseEvent } from "../voice/hotkey-chord"
import { initialPtt, reducePtt, type PttEffect, type PttState } from "../voice/ptt-reducer"
import { PAGE_INSERT_FALLBACK_HINT } from "../voice/insert-target"
import { playVoiceSfx, shouldPlayVoiceSfx, VOICE_SOUND_EFFECTS_KEY, parseVoiceSoundEffectsPref } from "../voice/voice-sfx"
import { type VoicePrivacyKind } from "../voice/privacy-copy"
import {
  SYSTEM_LISTEN_HINT,
  TOAST_SWITCHED_BROWSER,
  formatListenRemaining,
  localListeningStatusLabel,
  localSttBannerCta,
  mapLocalSttError,
} from "../voice/error-map"
import { EXTERNAL_WAITING_CANCEL_HINT } from "../voice/external-asr-ui"
import type { VoiceDraftProvenance, VoicePageTarget } from "../voice/types"
import { mergeFinalTranscript } from "../voice/text-merge"

/** Hint shown when originating page tab/document changed during recognition (`R34-P0-03`). */
const PAGE_INSERT_TARGET_CHANGED_HINT = "原页面标签或文档已切换，已取消自动写入页面"
/** Hint shown when page insertion was dispatched but acknowledgement was lost (`R40-P1-11`). */
const PAGE_INSERT_OUTCOME_UNKNOWN_HINT = "页面写入结果未确认，请先检查目标页面内容，勿重复写入"
/** In-process single-owner page-gesture election across co-mounted composer instances (`R36-P1-04`). */
const claimedPageTokensInProcess = new Map<string, string>()
let activeTokenlessPageOwner: string | null = null
let composerVoiceViewSeq = 0

export type UseComposerVoiceOpts = {
  textRef: { current: string }
  setText: (value: string | ((prev: string) => string)) => void
  /** Capture current draft owner & provenance for voice refine snapshot binding (`R31-P0-01`). */
  getDraftProvenance?: () => { owner: string | null; provenance: VoiceDraftProvenance }
  /** Atomically apply text + restored provenance when restoring/refining voice draft (`R31-P0-01`, `R32-P0-01`). */
  applyDraftWithProvenance?: (text: string, provenance: VoiceDraftProvenance, expectedOwner?: string | null) => void
  /** Conditionally retract speculative flushed composer text for a prior owner after thread switch (`R37-P1-03`). */
  retractOwnerDraft?: (
    owner: string | null,
    baseText: string,
    expectedCurrent: string,
    provenance: VoiceDraftProvenance | null,
  ) => void
  /** Monotonic composer draft revision (bumps on text or threadRef edits, `R34-P1-03`). */
  getDraftRevision?: () => number
  textareaRef: { current: HTMLTextAreaElement | null }
  threadBusy: boolean
  needsThread: boolean
  isWorker: boolean
  closePanel: () => void
  setComposeOpen: (open: boolean) => void
}

export function useComposerVoice({
  textRef,
  setText,
  getDraftProvenance,
  applyDraftWithProvenance,
  retractOwnerDraft,
  getDraftRevision,
  textareaRef,
  threadBusy,
  needsThread,
  isWorker,
  closePanel,
  setComposeOpen,
}: UseComposerVoiceOpts) {
  const { state, dispatch } = useAgentStore()
  const [voicePrivacyOpen, setVoicePrivacyOpen] = useState(false)
  const [voiceLevel, setVoiceLevel] = useState(0)
  const [pttLocked, setPttLocked] = useState(false)
  const [voiceCapsuleHint, setVoiceCapsuleHint] = useState<string | null>(null)
  const [voiceSoundEffects, setVoiceSoundEffects] = useState(true)
  const [postprocessedBadge, setPostprocessedBadge] = useState(false)
  const activeThreadIdRef = useRef<string | null>(state.activeThreadId ?? null)
  activeThreadIdRef.current = state.activeThreadId ?? null
  // Dirty-check mirror ONLY for an in-flight page refine (never triggers insertion on idle, `R33-P0-02`).
  const pendingPageDraftRef = useRef<{ owner: string | null; text: string } | null>(null)
  const pttRef = useRef<PttState>(initialPtt)
  const pttTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const pttActiveSourceRef = useRef<"sidepanel" | "page" | null>(null)
  /** Unique view instance ID for single-owner page-PTT election (`R36-P1-04`). */
  const viewIdRef = useRef<string | null>(null)
  if (!viewIdRef.current) {
    composerVoiceViewSeq += 1
    viewIdRef.current = `cv-${composerVoiceViewSeq}-${Math.random().toString(36).slice(2, 8)}`
  }
  /** Monotonic per-gesture token so release/discard can only affect the exact gesture that started (`R35-P1-01`). */
  const pttGestureSeqRef = useRef(0)
  const pttOwnedGestureIdRef = useRef<number | null>(null)
  const pttHoldNotifiedRef = useRef(false)
  /** Tracks an unstarted native desktop hold claim separately from recording ownership (`R43-P1-03`). */
  const pttNativeClaimRef = useRef<{ gestureId: number; sessionId: string } | null>(null)
  /**
   * Tracks the live desktop session ID for which this view sent `active: true` and has NOT
   * yet started recording or emitted terminal `finished: true` — including when an explicit
   * composer mic click superseded the PTT hold while mic permission is pending (`R46-P1-04`).
   */
  const unsettledDesktopHoldSessionRef = useRef<string | null>(null)
  const pttChordLabelRef = useRef("")
  /** Originating page tab/document captured on `voice.ptt.from_page` down (`R34-P0-03`). */
  const pttPendingPageTargetRef = useRef<VoicePageTarget | undefined>(undefined)
  /** Privacy sheet: v1 browser · v2 local · v3 continuous/refiner. */
  const [voicePrivacyKind, setVoicePrivacyKind] = useState<VoicePrivacyKind>("v1")
  /** Fail-closed lastKnown engine when companion state not yet mirrored. */
  const [lastKnownVoiceEngine, setLastKnownVoiceEngine] = useState<
    "browser" | "local" | "system" | "external" | null
  >(null)
  /** Post-CTA residual note after「改用浏览器听写」(Task 7). */
  const [engineSwitchNote, setEngineSwitchNote] = useState<string | null>(null)
  // Path B: lastKnownVoiceEngine for disconnect fail-closed (SoT §7 / ADR-023 L13).
  useEffect(() => {
    try {
      chrome.storage.local.get(["lastKnownVoiceEngine"], (result) => {
        if (
          result.lastKnownVoiceEngine === "local" ||
          result.lastKnownVoiceEngine === "browser" ||
          result.lastKnownVoiceEngine === "system" ||
          result.lastKnownVoiceEngine === "external"
        ) {
          setLastKnownVoiceEngine(result.lastKnownVoiceEngine)
        }
      })
    } catch {
      /* ignore */
    }
  }, [])

  // Keep lastKnown in sync when live voice.model.state arrives
  useEffect(() => {
    const eng = state.voiceModel?.sttEngine
    if (eng === "local" || eng === "browser" || eng === "system" || eng === "external") {
      setLastKnownVoiceEngine(eng)
    }
  }, [state.voiceModel?.sttEngine])

  // Path B mic matrix (plan Task 6): engine from live state or lastKnown.
  // #259: "system" passes through; useVoiceInput fail-closes it to browser
  // off-win32 / when the helper probe is not green.
  const sttEngine: "browser" | "local" | "system" | "external" =
    state.voiceModel?.sttEngine === "local" ||
    (state.voiceModel == null && lastKnownVoiceEngine === "local")
      ? "local"
      : state.voiceModel?.sttEngine === "system" ||
          (state.voiceModel == null && lastKnownVoiceEngine === "system")
        ? "system"
        : state.voiceModel?.sttEngine === "external" ||
            (state.voiceModel == null && lastKnownVoiceEngine === "external")
          ? "external"
          : "browser"
  const activeModelId =
    state.voiceModel?.localModelId || "medium"
  const localModelReady =
    state.voiceModel?.models?.[activeModelId]?.status === "ready"
  const localBinaryReady = state.voiceModel?.binary?.status === "ready"
  const desktop = state.voiceModel?.desktopVoice
  const desktopInputAllowed = !desktop || (state.connectionState === "connected" && desktop.dictation && !!desktop.session)
  const desktopSession = useRef(desktop?.session)
  const renderDesktopSessionRef = useRef(desktop?.session)
  const renderThreadIdRef = useRef<string | null>(state.activeThreadId ?? null)
  const prevDesktopSessionRef = useRef(desktop?.session)
  /** Desktop session & thread identities bound synchronously when the current PTT gesture initiated (`R47-P1-03`, `R49-P1-06`). */
  const pttGestureDesktopSessionRef = useRef<string | undefined>(undefined)
  const pttGestureThreadIdRef = useRef<string | null | undefined>(undefined)
  /** Tracks whether an unsettled desktop hold belongs to `"ptt"` or was transferred to a superseding `"mic"` click (`R49-P1-07`). */
  const unsettledHoldOwnerRef = useRef<"ptt" | "mic" | null>(null)
  desktopSession.current = desktop?.session
  // Synchronous render-time fence (`R47-P1-03`, `R49-P1-06`): if `desktop.session` OR
  // `activeThreadId` changed during render BEFORE passive `useEffect` flushes, cancel any
  // pending hold timer and clear gesture/claim state immediately so a timer firing between
  // render and effect can NEVER claim a replacement session or thread!
  const currentThreadId = state.activeThreadId ?? null
  if (
    renderDesktopSessionRef.current !== desktop?.session ||
    renderThreadIdRef.current !== currentThreadId
  ) {
    const sessionChanged = renderDesktopSessionRef.current !== desktop?.session
    renderDesktopSessionRef.current = desktop?.session
    renderThreadIdRef.current = currentThreadId
    if (pttTimerRef.current) {
      clearTimeout(pttTimerRef.current)
      pttTimerRef.current = null
    }
    pttRef.current = initialPtt
    pttGestureDesktopSessionRef.current = undefined
    pttGestureThreadIdRef.current = undefined
    pttActiveSourceRef.current = null
    pttPendingPageTargetRef.current = undefined
    pttOwnedGestureIdRef.current = null
    pttNativeClaimRef.current = null
    pttHoldNotifiedRef.current = false
    if (sessionChanged) {
      unsettledDesktopHoldSessionRef.current = null
      unsettledHoldOwnerRef.current = null
    }
  }
  const companionConnected = state.connectionState === "connected"

  const notifyHoldState = useCallback(
    (active: boolean, chordLabel?: string, finished = false, explicitSessionId?: string) => {
      try {
        if (finished && !active) {
          const targetSession = explicitSessionId ?? desktopSession.current
          // Idempotent single-settlement ledger (`R45-P1-03`, `R48-P1-04`):
          // NEVER settle a replacement desktop session AND NEVER emit a duplicate
          // `finished: true` after `unsettledDesktopHoldSessionRef` has already been consumed!
          if (
            !targetSession ||
            targetSession !== desktopSession.current ||
            unsettledDesktopHoldSessionRef.current !== targetSession
          ) {
            return
          }
          unsettledDesktopHoldSessionRef.current = null
          unsettledHoldOwnerRef.current = null
          // Native `dictation.rs:157` allows ONLY `active` and `finished` (no `chord`) on terminal settlement (`R41-P1-05`).
          chrome.runtime.sendMessage({
            type: "voice.dictation.hold_state",
            sessionId: targetSession,
            v: 1,
            active: false,
            finished: true,
          })
          return
        }
        if (active && desktopSession.current) {
          unsettledDesktopHoldSessionRef.current = desktopSession.current
          unsettledHoldOwnerRef.current = "ptt"
        }
        chrome.runtime.sendMessage({
          type: "voice.dictation.hold_state",
          ...(desktopSession.current ? { sessionId: desktopSession.current } : {}),
          v: 1,
          active,
          chord: chordLabel || pttChordLabelRef.current,
        })
      } catch {
        /* */
      }
    },
    [],
  )

  // Native grants and external recipient identities belong to one connection.
  useEffect(() => {
    if (!companionConnected) return
    try {
      chrome.runtime.sendMessage({ type: "voice.model.get_state" })
    } catch {
      /* */
    }
  }, [companionConnected])

  // #259: probe the Windows system recognizer once per companion connection —
  // needed both for the configured-system chain and the browser→system escalation.
  useEffect(() => {
    if (!companionConnected) return
    try {
      chrome.runtime.sendMessage({ type: "voice.system.state" })
    } catch {
      /* */
    }
  }, [companionConnected])

  // threadBusy / no thread still block; local readiness is gated inside useVoiceInput
  // so a click can surface mapLocalSttError banners.
  // Mtg1: meeting live capture holds global max-1 STT — block dictation start.
  const voiceAllowStart =
    desktopInputAllowed &&
    !threadBusy &&
    !needsThread &&
    state.voiceInputEnabled !== false &&
    !state.meetingCaptureActive

  const voice = useVoiceInput({
    language: state.chatDictationLanguage,
    // Session destination is bound inside `useVoiceInput` at accepted start; page
    // dictation NEVER reads composer text or provenance (`R32-P0-02`, `R33-P0-01`).
    getBaseText: (destination) => (destination === "page" ? "" : textRef.current),
    getDraftProvenance: (destination) =>
      destination === "page"
        ? { owner: activeThreadIdRef.current, provenance: {} }
        : (getDraftProvenance?.() ?? { owner: activeThreadIdRef.current, provenance: {} }),
    realtimeStreaming: state.voiceRealtimeStreaming !== false,
    onLevel: (level) => setVoiceLevel(level),
    onDraft: (merged, meta) => {
      setPostprocessedBadge(meta?.postprocessed === true)
      if (meta?.destination === "page") {
        const expectedOwner = meta.owner ?? null
        if (activeThreadIdRef.current !== expectedOwner) {
          pendingPageDraftRef.current = null
          return
        }
        if (meta.finalCommit === true) {
          pendingPageDraftRef.current = null
          if (!merged) return
          chrome.runtime.sendMessage(
            {
              type: "voice.ptt.insert_text",
              text: merged,
              ...(meta.sessionId ? { sessionId: meta.sessionId } : {}),
              ...(meta.pageTarget ? { pageTarget: meta.pageTarget } : {}),
            },
            (res) => {
              if (activeThreadIdRef.current !== expectedOwner) return
              if (chrome.runtime.lastError || !res || res.outcome_unknown === true) {
                // Post-dispatch unknown outcome (lost SW response or lost renderer ack):
                // NEVER claim cancellation or copy the same text into the composer (`R40-P1-11`).
                setVoiceCapsuleHint(PAGE_INSERT_OUTCOME_UNKNOWN_HINT)
                return
              }
              if (res.ok === false) {
                // Only fall back to composer if the originating thread is STILL active
                // AND the rejection was an explicit pre-write refusal NOT due to a tab/doc change (`R33-P0-02`, `R34-P0-03`).
                if (res.targetChanged === true) {
                  setVoiceCapsuleHint(PAGE_INSERT_TARGET_CHANGED_HINT)
                  return
                }
                setText((prev) => mergeFinalTranscript(prev, [merged]))
                setVoiceCapsuleHint(PAGE_INSERT_FALLBACK_HINT)
              }
            },
          )
        } else {
          pendingPageDraftRef.current = { owner: expectedOwner, text: merged }
        }
        return
      }
      if (applyDraftWithProvenance) {
        applyDraftWithProvenance(merged, meta?.provenance ?? {}, meta?.owner)
      } else {
        if (meta?.owner !== undefined && meta.owner !== activeThreadIdRef.current) return
        setText(merged)
      }
      requestAnimationFrame(() => {
        const el = textareaRef.current
        if (!el) return
        el.focus()
        const len = merged.length
        el.setSelectionRange(len, len)
      })
    },
    threadId: state.activeThreadId,
    allowStart: voiceAllowStart,
    enabled: state.voiceInputEnabled !== false,
    privacyAck: state.voicePrivacyAckV1 === true,
    onNeedPrivacyAck: () => {
      setVoicePrivacyKind("v1")
      setVoicePrivacyOpen(true)
    },
    onNeedPermissionBootstrap: (engine) => {
      try {
        const url = new URL(chrome.runtime.getURL("tabs/voice-permission.html"))
        url.searchParams.set("engine", engine)
        chrome.tabs.create({ url: url.href })
      } catch {
        /* ignore */
      }
    },
    sttEngine,
    companionConnected,
    localReady: { model: localModelReady, binary: localBinaryReady },
    desktopVoiceSession: desktop?.session,
    systemState: state.voiceSystemState,
    localStateHydrated: state.voiceModel != null,
    autoFallbackToBrowser: state.voiceModel?.autoFallbackToBrowser !== false,
    privacyAckV2: state.voicePrivacyAckV2 === true,
    onNeedPrivacyAckV2: () => {
      setVoicePrivacyKind("v2")
      setVoicePrivacyOpen(true)
    },
    modelId: activeModelId,
    dictationMode: state.voiceDictationMode === "continuous" ? "continuous" : "classic",
    privacyAckV3: state.voicePrivacyAckV3 === true,
    onNeedPrivacyAckV3: () => {
      setVoicePrivacyKind("v3")
      setVoicePrivacyOpen(true)
    },
    asrRefinerEnabled: state.asrRefinerEnabled === true && (!desktop || desktop.refine),
    externalState: state.voiceModel?.external,
    externalMaxDurationMs: state.voiceModel?.external?.maxDurationMs,
    externalMaxBytes: state.voiceModel?.external?.maxBytes,
    externalRequestTimeoutMs: state.voiceModel?.external?.requestTimeoutMs,
    getDraftRevision,
    retractOwnerDraft,
    getCurrentDraft: (destination) =>
      destination === "page"
        ? (pendingPageDraftRef.current?.owner === activeThreadIdRef.current
            ? pendingPageDraftRef.current.text
            : "")
        : textRef.current,
    onSessionStarted: () => {
      // Recording actually began; active adapter/session now owns desktop grant lifecycle (`R46-P1-04`).
      unsettledDesktopHoldSessionRef.current = null
    },
    onUnstartedStartFailed: () => {
      // If a superseding composer mic click fails before recording opens (e.g., mic permission
      // denied/prompt or pre-start gate failure), settle the still-unsettled desktop PTT hold
      // ONCE for the exact live session (`R46-P1-04`).
      const unsettled = unsettledDesktopHoldSessionRef.current
      if (unsettled && unsettled === desktopSession.current) {
        pttNativeClaimRef.current = null
        pttHoldNotifiedRef.current = false
        notifyHoldState(false, undefined, true, unsettled)
      }
    },
  })

  // Mirror dictation activity for MeetingPanel mutual-exclusion (SoT Mtg1).
  useEffect(() => {
    const active =
      voice.listening === true ||
      voice.processing === true ||
      voice.refining === true
    dispatch({ type: "SET_DICTATION_CAPTURE_ACTIVE", active })
  }, [voice.listening, voice.processing, voice.refining, dispatch])

  // D2 hold: keep stable refs so effect is NOT torn down every listenTick (REJECT #1).
  const holdStartRef = useRef(voice.holdStart)
  const holdStopRef = useRef(voice.holdStop)
  const holdAbortRef = useRef(voice.holdAbort)
  holdStartRef.current = voice.holdStart
  holdStopRef.current = voice.holdStop
  holdAbortRef.current = voice.holdAbort
  const meetingCaptureRef = useRef(state.meetingCaptureActive)
  meetingCaptureRef.current = state.meetingCaptureActive
  const voiceAllowStartRef = useRef(voiceAllowStart)
  voiceAllowStartRef.current = voiceAllowStart
  const voicePhaseRef = useRef(voice.phase)
  voicePhaseRef.current = voice.phase
  const privacyRef = useRef({
    v1: state.voicePrivacyAckV1 === true,
    v2: state.voicePrivacyAckV2 === true,
    v3: state.voicePrivacyAckV3 === true,
  })
  privacyRef.current = {
    v1: state.voicePrivacyAckV1 === true,
    v2: state.voicePrivacyAckV2 === true,
    v3: state.voicePrivacyAckV3 === true,
  }

  /** Retire armed PTT gesture, timer, page target, and (optionally) the gesture-owned hold (`R35-P0-01`, `R35-P1-01`). */
  const retirePttGesture = useCallback(
    (abortActive: boolean, options?: { skipNativeSettlement?: boolean; hotkeyOnly?: boolean }) => {
      if (pttTimerRef.current) {
        clearTimeout(pttTimerRef.current)
        pttTimerRef.current = null
      }
      pttRef.current = initialPtt
      setPttLocked(false)
      pttGestureDesktopSessionRef.current = undefined
      pttGestureThreadIdRef.current = undefined
      pttActiveSourceRef.current = null
      pttPendingPageTargetRef.current = undefined
      pendingPageDraftRef.current = null
      if (activeTokenlessPageOwner === viewIdRef.current) {
        activeTokenlessPageOwner = null
      }
      const ownedGid = pttOwnedGestureIdRef.current
      pttOwnedGestureIdRef.current = null
      const pendingNativeClaim = pttNativeClaimRef.current
      pttNativeClaimRef.current = null
      const claimMatchesLiveSession = Boolean(
        pendingNativeClaim && pendingNativeClaim.sessionId === desktopSession.current,
      )
      const wasUnstartedDesktop =
        Boolean(desktopSession.current) &&
        (voicePhaseRef.current === "idle" || voicePhaseRef.current === "error")
      if (options?.skipNativeSettlement) {
        pttHoldNotifiedRef.current = false
        unsettledDesktopHoldSessionRef.current = null
        unsettledHoldOwnerRef.current = null
      }
      let ownedStillActive = true
      if (abortActive && ownedGid != null) {
        ownedStillActive = holdAbortRef.current(ownedGid) === true
      }
      if (options?.skipNativeSettlement) {
        return
      }
      // Read `unsettledDesktopHoldSessionRef` LIVE after `holdAbortRef` (never from a
      // pre-abort snapshot) so `holdAbort`'s settlement callback and cleanup never emit
      // duplicate `finished: true` frames (`R48-P1-04`).
      const liveUnsettledSession =
        unsettledDesktopHoldSessionRef.current &&
        unsettledDesktopHoldSessionRef.current === desktopSession.current
          ? unsettledDesktopHoldSessionRef.current
          : null
      if (pttHoldNotifiedRef.current) {
        pttHoldNotifiedRef.current = false
        // Settle an unstarted native claim ONLY when its bound `sessionId` still matches
        // the live desktop session (`R44-P1-03`, `R45-P1-03`), while never settling a
        // hold superseded by an explicit composer click (`R42-P1-04`).
        if (ownedStillActive || claimMatchesLiveSession) {
          if (pendingNativeClaim && !claimMatchesLiveSession) return
          notifyHoldState(
            false,
            undefined,
            wasUnstartedDesktop || claimMatchesLiveSession,
            pendingNativeClaim?.sessionId,
          )
        }
      } else if (
        abortActive &&
        liveUnsettledSession &&
        wasUnstartedDesktop &&
        !(options?.hotkeyOnly && unsettledHoldOwnerRef.current === "mic")
      ) {
        // A superseded desktop hold whose replacement mic click was also aborted by thread
        // switch / unmount / meeting-capture before starting still settles once (`R46-P1-04`),
        // whereas hotkey-only teardown (`dictationHotkeyEnabled` / sound-effects toggle)
        // MUST leave an active superseding composer mic click intact (`R49-P1-07`)!
        notifyHoldState(false, undefined, true, liveUnsettledSession)
      }
    },
    [notifyHoldState],
  )

  // Immediately retire any pending hold timer, gesture state, or stale native claim
  // whenever the host replaces or revokes `desktop.session` (`A -> B`, `A -> undefined`,
  // or `undefined -> B`) so an unarmed or armed hold started under A can NEVER claim or
  // terminate replacement session B (`R45-P1-03`, `R46-P1-03`).
  useEffect(() => {
    const liveSess = desktop?.session
    if (prevDesktopSessionRef.current === liveSess) return
    prevDesktopSessionRef.current = liveSess
    retirePttGesture(true, { skipNativeSettlement: true })
  }, [desktop?.session, retirePttGesture])

  // #258 PTT dual-mode on the existing hold chord (default still off).
  useEffect(() => {
    try {
      chrome.storage.local.get(VOICE_SOUND_EFFECTS_KEY, (res) => {
        setVoiceSoundEffects(parseVoiceSoundEffectsPref(res[VOICE_SOUND_EFFECTS_KEY]))
      })
    } catch {
      /* */
    }
  }, [])

  // Retire the entire gesture, timer, page target, and hold state on thread switch / unmount (`R33-P0-02`, `R34-P0-03`, `R35-P0-01`).
  useEffect(() => {
    retirePttGesture(true)
    return () => {
      retirePttGesture(true)
    }
  }, [state.activeThreadId, retirePttGesture])

  // Retire any armed gesture / pending hold when meeting capture activates or capture is prohibited (`R35-P0-01`).
  useEffect(() => {
    if (state.meetingCaptureActive || !voiceAllowStart) {
      retirePttGesture(true)
    }
  }, [state.meetingCaptureActive, voiceAllowStart, retirePttGesture])

  useEffect(() => {
    if (!state.dictationHotkeyEnabled) return
    const chord = parseHotkeyChord(state.dictationHotkeyChord)
    if (!chord) return
    pttChordLabelRef.current = chord.label

    const play = (kind: "start" | "stop" | "cancel" | "done", accidental = false) => {
      if (
        !shouldPlayVoiceSfx({
          enabled: state.voiceSoundEffects !== false,
          privacySheetOpen: voicePrivacyOpen,
          accidental,
        })
      ) {
        return
      }
      playVoiceSfx(kind)
    }

    const notifyHold = (active: boolean, finished = false) => {
      pttHoldNotifiedRef.current = active
      notifyHoldState(active, chord.label, finished)
    }

    const applyEffect = (effect: PttEffect, source: "sidepanel" | "page") => {
      if (effect === "start" || effect === "lock") {
        // A desktop speech grant allows editing the draft. It never grants
        // permission to type into whichever web page happens to be focused.
        // Pass destination + originating pageTarget + unique gestureId into `holdStart`
        // so a rejected start NEVER mutates an existing session and later release/discard
        // can only act on this exact gesture (`R33-P0-01`, `R34-P0-03`, `R35-P1-01`).
        const gestureBoundSession = pttGestureDesktopSessionRef.current
        const gestureBoundThread = pttGestureThreadIdRef.current
        // Fail closed if `desktop.session` OR `activeThreadId` changed between gesture
        // initiation and arming/claim completion (`R47-P1-03`, `R49-P1-06`).
        if (
          gestureBoundSession !== desktopSession.current ||
          gestureBoundThread !== activeThreadIdRef.current
        ) {
          retirePttGesture(true, { skipNativeSettlement: true })
          return
        }
        const destination: "composer" | "page" =
          source === "page" && !desktopSession.current ? "page" : "composer"
        const pageTarget = destination === "page" ? pttPendingPageTargetRef.current : undefined
        // Carry originating page gesture token for cross-document election even when
        // desktop dictation routes output to composer (`R37-P1-04`).
        const claimTargetToken =
          source === "page" ? pttPendingPageTargetRef.current?.targetToken : undefined
        pttGestureSeqRef.current += 1
        const gid = pttGestureSeqRef.current
        // Bind `pttOwnedGestureIdRef` BEFORE calling `holdStartRef` so synchronous
        // `onHoldClaimed` (non-page chords) AND async `onHoldClaimed` (after winning
        // `voice.ptt.claim_gesture`) both recognize this exact gesture, while election
        // losers NEVER send `voice.dictation.hold_state` (`R39-P1-03`).
        pttOwnedGestureIdRef.current = gid
        const ok = holdStartRef.current({
          privacyAck: privacyRef.current.v1,
          privacyAckV2: privacyRef.current.v2,
          privacyAckV3: privacyRef.current.v3,
          destination,
          gestureId: gid,
          viewId: viewIdRef.current || undefined,
          ...(claimTargetToken ? { claimTargetToken } : {}),
          ...(pageTarget ? { pageTarget } : {}),
          onHoldClaimed: (claimedGid) => {
            if (pttOwnedGestureIdRef.current !== claimedGid) return
            if (
              gestureBoundSession !== desktopSession.current ||
              gestureBoundThread !== activeThreadIdRef.current
            ) {
              return
            }
            if (desktopSession.current) {
              pttNativeClaimRef.current = { gestureId: claimedGid, sessionId: desktopSession.current }
            }
            setPttLocked(effect === "lock")
            play("start")
            notifyHold(true)
          },
          onHoldClaimLost: (lostGid) => {
            if (pttOwnedGestureIdRef.current !== lostGid) return
            if (pttNativeClaimRef.current?.gestureId === lostGid) {
              pttNativeClaimRef.current = null
            }
            pttOwnedGestureIdRef.current = null
            pttActiveSourceRef.current = null
            pttPendingPageTargetRef.current = undefined
            pttRef.current = initialPtt
            setPttLocked(false)
          },
          onHoldUnstartedCancel: (cancelledGid) => {
            // Permission refusal (`prompt`/`denied`) or pre-start gate failure (`threadBusy`,
            // `!allowStart`, `!enabled`) definitively cancels this unstarted hold: settle the
            // claimed native desktop grant ONCE (`finished: true` without `chord`) ONLY if
            // that exact claimed session is still live (`R43-P1-03`, `R44-P1-03`, `R45-P1-03`).
            const claim = pttNativeClaimRef.current
            if (claim && claim.gestureId === cancelledGid) {
              pttNativeClaimRef.current = null
              if (pttHoldNotifiedRef.current) {
                pttHoldNotifiedRef.current = false
                if (claim.sessionId === desktopSession.current) {
                  notifyHoldState(false, undefined, true, claim.sessionId)
                }
              }
            }
          },
          onHoldSuperseded: (supersededGid) => {
            // An explicit composer mic click took over the desktop session; transfer
            // settlement ownership to `"mic"` WITHOUT emitting `finished: true` so
            // hotkey-only teardown cannot kill the replacement click (`R42-P1-04`, `R44-P1-03`, `R49-P1-07`).
            if (unsettledDesktopHoldSessionRef.current) {
              unsettledHoldOwnerRef.current = "mic"
            }
            if (pttNativeClaimRef.current?.gestureId === supersededGid) {
              pttNativeClaimRef.current = null
            }
            if (pttOwnedGestureIdRef.current === supersededGid) {
              pttOwnedGestureIdRef.current = null
              pttHoldNotifiedRef.current = false
            }
          },
          onHoldStarted: (startedGid) => {
            // Recording actually began; active adapter/session now owns desktop grant lifecycle (`R44-P1-03`).
            if (pttNativeClaimRef.current?.gestureId === startedGid) {
              pttNativeClaimRef.current = null
            }
            unsettledHoldOwnerRef.current = null
          },
        })
        if (!ok) {
          pttOwnedGestureIdRef.current = null
          pttActiveSourceRef.current = null
          pttPendingPageTargetRef.current = undefined
          pttRef.current = initialPtt
          setPttLocked(false)
        }
        return
      }
      if (effect === "commit") {
        setPttLocked(false)
        pttActiveSourceRef.current = null
        pttPendingPageTargetRef.current = undefined
        if (activeTokenlessPageOwner === viewIdRef.current) {
          activeTokenlessPageOwner = null
        }
        const ownedGid = pttOwnedGestureIdRef.current
        pttOwnedGestureIdRef.current = null
        if (ownedGid != null && pttNativeClaimRef.current?.gestureId === ownedGid) {
          pttNativeClaimRef.current = null
        }
        // If a claimed desktop hold is released BEFORE mic permission resolves and
        // opens a recording segment, settle the native grant with `finished: true`
        // ONLY when this gesture still synchronously owns the hold (a hold superseded
        // by clicking the composer mic MUST NOT retire the newer grant, `R41-P1-05`, `R42-P1-04`).
        const unstartedDesktop =
          Boolean(desktopSession.current) &&
          (voicePhaseRef.current === "idle" || voicePhaseRef.current === "error")
        let ownedActive = false
        if (ownedGid != null) {
          ownedActive = holdStopRef.current(ownedGid) === true
          if (ownedActive) {
            play("stop")
            play("done")
          }
        }
        if (pttHoldNotifiedRef.current) {
          if (ownedActive) {
            notifyHold(false, unstartedDesktop)
          } else {
            pttHoldNotifiedRef.current = false
          }
        }
        return
      }
      if (effect === "discard") {
        setPttLocked(false)
        // Retain originating page source & target while `await_double` is pending so
        // originating-page `blur` during the double-tap window settles BOTH state machines
        // in lockstep instead of leaving sidepanel in `await_double` (`R42-P1-09`).
        if (pttRef.current.phase === "idle") {
          pttActiveSourceRef.current = null
          pttPendingPageTargetRef.current = undefined
          if (activeTokenlessPageOwner === viewIdRef.current) {
            activeTokenlessPageOwner = null
          }
        }
        // Only abort the exact recording owned by this discarded PTT gesture; an
        // accidental <300ms page tap while unrelated composer dictation is processing
        // or superseded by a newer click MUST NOT abort it (`R34-P1-02`, `R35-P1-01`).
        const ownedGid = pttOwnedGestureIdRef.current
        pttOwnedGestureIdRef.current = null
        if (ownedGid != null && pttNativeClaimRef.current?.gestureId === ownedGid) {
          pttNativeClaimRef.current = null
        }
        const unstartedDesktop =
          Boolean(desktopSession.current) &&
          (voicePhaseRef.current === "idle" || voicePhaseRef.current === "error")
        let ownedActive = false
        if (ownedGid != null) {
          pendingPageDraftRef.current = null
          ownedActive = holdAbortRef.current(ownedGid) === true
        }
        if (pttHoldNotifiedRef.current) {
          if (ownedActive) {
            notifyHold(false, unstartedDesktop)
          } else {
            pttHoldNotifiedRef.current = false
          }
        }
      }
    }

    let lastTapOrigin: {
      source: "sidepanel" | "page"
      tabId?: number
      docId?: string
      targetToken?: string
    } | null = null
    // Tracks which prior tap token (if any) promoted the current `locked` state so an
    // asynchronous `stale_page_gesture` rejection on that prior tap still demotes/aborts
    // the invalid lock (`R57-P1-13`).
    let lockedFromPriorTap: {
      priorToken: string
      currentToken?: string
      downAt: number
      released: boolean
    } | null = null
    // Tracks whether background actually confirmed `locked: true` acceptance for the
    // current `locked` session (`R58-P2-04`) so a transient unconfirmed lock created by a
    // delayed batch of stale taps is cleanly discarded when a promoted `freshStart` arrives!
    let lockedConfirmedByBackground = false

    const armTick = (until: number | null, source: "sidepanel" | "page", skipLocalTimer = false) => {
      if (pttTimerRef.current) clearTimeout(pttTimerRef.current)
      pttTimerRef.current = null
      if (until == null || skipLocalTimer) return
      const armedSession = pttGestureDesktopSessionRef.current
      const armedThread = pttGestureThreadIdRef.current
      const wait = Math.max(0, until - Date.now())
      pttTimerRef.current = setTimeout(() => {
        pttTimerRef.current = null
        // Verify BOTH desktop session AND thread identity bound at gesture initiation
        // before firing timer (`R47-P1-03`, `R49-P1-06`).
        if (
          armedSession !== desktopSession.current ||
          pttGestureDesktopSessionRef.current !== desktopSession.current ||
          armedThread !== activeThreadIdRef.current ||
          pttGestureThreadIdRef.current !== activeThreadIdRef.current
        ) {
          retirePttGesture(true, { skipNativeSettlement: true })
          return
        }
        const prevTarget = pttPendingPageTargetRef.current
        const prevSource = pttActiveSourceRef.current
        const next = reducePtt(pttRef.current, { type: "tick", now: Math.max(Date.now(), until + 1) })
        pttRef.current = next.state
        if (next.state.phase === "idle") {
          if (next.state.lastTapUpAt != null && prevSource) {
            lastTapOrigin = {
              source: prevSource,
              tabId: prevTarget?.tabId,
              docId: prevTarget?.docId,
              targetToken: prevTarget?.targetToken,
            }
          } else {
            lastTapOrigin = null
          }
          pttActiveSourceRef.current = null
          pttPendingPageTargetRef.current = undefined
          if (activeTokenlessPageOwner === viewIdRef.current) {
            activeTokenlessPageOwner = null
          }
        }
        applyEffect(next.effect, source)
      }, wait)
    }

    const feed = (
      type: "down" | "up" | "esc" | "blur" | "tick" | "stop_locked",
      source: "sidepanel" | "page",
      pageTarget?: VoicePageTarget,
      eventAt?: number,
      pageAuthoritative = false,
      freshStart = false,
    ) => {
      if (meetingCaptureRef.current) {
        // Block new dictation starts during meeting capture, but ALWAYS process
        // release/cancellation to retire any armed gesture or pending permission (`R35-P0-01`).
        if (type === "down" || type === "tick") {
          if (type === "down" && source === "page" && pageTarget?.tabId) {
            try {
              chrome.runtime.sendMessage({
                type: "voice.ptt.page_reset",
                tabId: pageTarget.tabId,
                docId: pageTarget.docId,
                gestureId: pageTarget.gestureId,
                targetToken: pageTarget.targetToken,
              })
            } catch {
              /* */
            }
          }
          return
        }
        retirePttGesture(true)
        return
      }
      const prevTargetBeforeDown = pttPendingPageTargetRef.current
      if (type === "down" && source === "page" && pttRef.current.phase === "locked") {
        // Bind unconfirmed-lock replacement strictly to the exact superseded page gesture
        // on the SAME `(tabId, docId)` with a distinct `targetToken` (`R58-P2-04`, `R59-P1-08`).
        // NEVER discard or prematurely commit an unrelated local sidepanel recording or
        // another tab/document's recording!
        const sameSupersededPageLock =
          freshStart &&
          pttActiveSourceRef.current === "page" &&
          !lockedConfirmedByBackground &&
          prevTargetBeforeDown != null &&
          pageTarget != null &&
          prevTargetBeforeDown.tabId === pageTarget.tabId &&
          prevTargetBeforeDown.docId === pageTarget.docId &&
          prevTargetBeforeDown.targetToken !== pageTarget.targetToken
        if (sameSupersededPageLock) {
          if (pttTimerRef.current) {
            clearTimeout(pttTimerRef.current)
            pttTimerRef.current = null
          }
          lockedFromPriorTap = null
          lastTapOrigin = null
          pttRef.current = initialPtt
          setPttLocked(false)
          applyEffect("discard", "page")
        } else if (
          pttActiveSourceRef.current !== "page" ||
          freshStart ||
          (prevTargetBeforeDown != null &&
            pageTarget != null &&
            (prevTargetBeforeDown.tabId !== pageTarget.tabId ||
              prevTargetBeforeDown.docId !== pageTarget.docId))
        ) {
          if (pageTarget?.tabId) {
            try {
              chrome.runtime.sendMessage({
                type: "voice.ptt.page_reset",
                tabId: pageTarget.tabId,
                docId: pageTarget.docId,
                gestureId: pageTarget.gestureId,
                targetToken: pageTarget.targetToken,
              })
            } catch {
              /* */
            }
          }
          return
        }
      } else if (
        type === "down" &&
        source === "page" &&
        pttRef.current.phase === "holding" &&
        (pttActiveSourceRef.current !== "page" ||
          prevTargetBeforeDown?.tabId !== pageTarget?.tabId ||
          prevTargetBeforeDown?.docId !== pageTarget?.docId)
      ) {
        if (pageTarget?.tabId) {
          try {
            chrome.runtime.sendMessage({
              type: "voice.ptt.page_reset",
              tabId: pageTarget.tabId,
              docId: pageTarget.docId,
              gestureId: pageTarget.gestureId,
              targetToken: pageTarget.targetToken,
            })
          } catch {
            /* */
          }
        }
        return
      } else if (
        type === "down" &&
        source === "page" &&
        pttRef.current.phase === "holding" &&
        !pttRef.current.armed &&
        pttActiveSourceRef.current === "page" &&
        prevTargetBeforeDown?.tabId === pageTarget?.tabId &&
        prevTargetBeforeDown?.docId === pageTarget?.docId &&
        (freshStart ||
          (Boolean(pageTarget?.targetToken) &&
            Boolean(prevTargetBeforeDown?.targetToken) &&
            pageTarget!.targetToken !== prevTargetBeforeDown!.targetToken))
      ) {
        // Same-document newer page gesture superseded an un-armed `holding` gesture whose
        // release/restore raced across views (`R63-P1-04`): reset cleanly to `initialPtt`
        // BEFORE admission so the new token is bound and never stranded on the old token!
        if (pttTimerRef.current) {
          clearTimeout(pttTimerRef.current)
          pttTimerRef.current = null
        }
        lastTapOrigin = null
        pttRef.current = initialPtt
      }
      if (type === "down" && (pttRef.current.phase === "idle" || pttRef.current.phase === "await_double")) {
        const ph = voicePhaseRef.current
        if (!voiceAllowStartRef.current || (ph !== "idle" && ph !== "error")) {
          if (pttRef.current.phase === "await_double") retirePttGesture(false)
          // Keep originating page reducer synchronized when sidepanel rejects a page
          // down (e.g., while `threadBusy`), correlated strictly to the rejected gesture
          // generation so delayed delivery can NEVER reset a newer recording (`R46-P1-05`, `R47-P1-05`).
          if (source === "page" && pageTarget?.tabId) {
            try {
              chrome.runtime.sendMessage({
                type: "voice.ptt.page_reset",
                tabId: pageTarget.tabId,
                docId: pageTarget.docId,
                gestureId: pageTarget.gestureId,
                targetToken: pageTarget.targetToken,
              })
            } catch {
              /* */
            }
          }
          return
        }
        // If `await_double` (or an expired tap preserved for late-delivered double-tap)
        // came from a different source or different page document/tab, reset to clean `idle`
        // so an unrelated second tap cannot falsely enter `locked` (`R42-P1-09`, `R45-P1-05`).
        if (
          pttRef.current.phase === "await_double" ||
          (pttRef.current.phase === "idle" && pttRef.current.lastTapUpAt != null)
        ) {
          const prevSource =
            pttRef.current.phase === "await_double"
              ? pttActiveSourceRef.current
              : (lastTapOrigin?.source ?? null)
          const prevTabId =
            pttRef.current.phase === "await_double"
              ? pttPendingPageTargetRef.current?.tabId
              : lastTapOrigin?.tabId
          const prevDocId =
            pttRef.current.phase === "await_double"
              ? pttPendingPageTargetRef.current?.docId
              : lastTapOrigin?.docId
          const sourceMismatch = prevSource !== null && prevSource !== source
          const docMismatch =
            source === "page" &&
            (prevTabId !== undefined || prevDocId !== undefined) &&
            (pageTarget?.tabId !== prevTabId || pageTarget?.docId !== prevDocId)
          if (sourceMismatch || docMismatch) {
            if (pttTimerRef.current) {
              clearTimeout(pttTimerRef.current)
              pttTimerRef.current = null
            }
            lastTapOrigin = null
            pttRef.current = initialPtt
          }
        }
        // A background-promoted fresh `"down"` (`freshStart === true`) starts a brand-new
        // gesture and MUST clear any stale tap history in asymmetric sibling views so it
        // can NEVER accidentally double-tap lock (`R57-P1-13`).
        if (freshStart) {
          if (pttTimerRef.current) {
            clearTimeout(pttTimerRef.current)
            pttTimerRef.current = null
          }
          lastTapOrigin = null
          pttRef.current = initialPtt
        }
        // Single-owner page-gesture election across co-mounted composer instances (`R36-P1-04`).
        if (source === "page") {
          const myViewId = viewIdRef.current!
          const tok = pageTarget?.targetToken?.trim()
          if (tok) {
            const owner = claimedPageTokensInProcess.get(tok)
            if (owner && owner !== myViewId) return
            if (!owner) {
              if (claimedPageTokensInProcess.size >= 64) {
                const oldest = claimedPageTokensInProcess.keys().next().value
                if (oldest) claimedPageTokensInProcess.delete(oldest)
              }
              claimedPageTokensInProcess.set(tok, myViewId)
            }
          } else {
            if (activeTokenlessPageOwner && activeTokenlessPageOwner !== myViewId) return
            activeTokenlessPageOwner = myViewId
          }
        }
        pttOwnedGestureIdRef.current = null
        pttGestureDesktopSessionRef.current = desktopSession.current
        pttGestureThreadIdRef.current = activeThreadIdRef.current
        pttActiveSourceRef.current = source
        // Capture fresh `pageTarget` on BOTH initial down and double-tap lock (`R35-P1-01`).
        pttPendingPageTargetRef.current = source === "page" ? pageTarget : undefined
      }
      if (type !== "down" && pttRef.current.phase === "idle") {
        if ((type === "blur" || type === "stop_locked") && pttRef.current.lastTapUpAt != null) {
          pttRef.current = initialPtt
          lastTapOrigin = null
        }
        return
      }
      const evNow =
        typeof eventAt === "number" && Number.isFinite(eventAt) ? eventAt : Date.now()
      const prevPhaseBeforeReduce = pttRef.current.phase
      const priorTapTokenBeforeDown =
        type === "down"
          ? prevPhaseBeforeReduce === "await_double"
            ? prevTargetBeforeDown?.targetToken
            : lastTapOrigin?.targetToken
          : undefined
      const prevSourceForIdle = pttActiveSourceRef.current
      const prevTargetForIdle = pttPendingPageTargetRef.current
      const next = reducePtt(pttRef.current, { type, now: evNow })
      pttRef.current = next.state
      setPttLocked(next.state.phase === "locked")
      if (type === "down" && next.state.phase === "locked") {
        lockedConfirmedByBackground = source !== "page"
        if (priorTapTokenBeforeDown) {
          lockedFromPriorTap = {
            priorToken: priorTapTokenBeforeDown,
            currentToken: pageTarget?.targetToken,
            downAt: evNow,
            released: false,
          }
        } else {
          lockedFromPriorTap = null
        }
      } else if (type === "up" && lockedFromPriorTap && next.state.phase === "locked") {
        lockedFromPriorTap.released = true
      } else if (next.state.phase !== "locked") {
        lockedFromPriorTap = null
        lockedConfirmedByBackground = false
      }
      if (next.state.phase === "idle") {
        if (next.state.lastTapUpAt != null && prevSourceForIdle) {
          lastTapOrigin = {
            source: prevSourceForIdle,
            tabId: prevTargetForIdle?.tabId,
            docId: prevTargetForIdle?.docId,
            targetToken: prevTargetForIdle?.targetToken,
          }
        } else {
          lastTapOrigin = null
        }
        if (next.effect === "none") {
          pttActiveSourceRef.current = null
          pttPendingPageTargetRef.current = undefined
          if (activeTokenlessPageOwner === viewIdRef.current) {
            activeTokenlessPageOwner = null
          }
        }
      } else {
        lastTapOrigin = null
      }
      // Notify background AFTER reducing the gesture so `locked` accurately reflects
      // whether this view established a locked recording (`R57-P2-02`), and immediately
      // clear local tap/gesture state if background rejects the gesture as stale or
      // cancelled (`R57-P1-13`).
      let acceptRejected = false
      let effectApplied = false
      if (type === "down" && source === "page" && pageTarget?.targetToken) {
        const acceptToken = pageTarget.targetToken
        const enteredLocked = next.state.phase === "locked"
        let acceptSettled = false
        const handleAcceptReply = (reply: any) => {
          if (acceptSettled) return
          acceptSettled = true
          if (reply && reply.ok === true) {
            if (
              enteredLocked &&
              pttRef.current.phase === "locked" &&
              pttPendingPageTargetRef.current?.targetToken === acceptToken
            ) {
              lockedConfirmedByBackground = true
            }
            return
          }
          if (!reply || reply.ok !== false) return
          acceptRejected = true
          const matchesActive = pttPendingPageTargetRef.current?.targetToken === acceptToken
          const matchesIdleTap = lastTapOrigin?.targetToken === acceptToken
          const matchesLockedPriorTap =
            lockedFromPriorTap !== null && lockedFromPriorTap.priorToken === acceptToken
          if (!matchesActive && !matchesIdleTap && !matchesLockedPriorTap) return
          if (pttTimerRef.current) {
            clearTimeout(pttTimerRef.current)
            pttTimerRef.current = null
          }
          if (matchesLockedPriorTap && lockedFromPriorTap) {
            const meta = lockedFromPriorTap
            lockedFromPriorTap = null
            setPttLocked(false)
            if (meta.released) {
              pttRef.current = initialPtt
              lastTapOrigin = null
              pttActiveSourceRef.current = null
              pttPendingPageTargetRef.current = undefined
            } else {
              // Demote invalid double-tap lock back to a normal unarmed hold on the current gesture.
              pttRef.current = reducePtt(initialPtt, { type: "down", now: meta.downAt }).state
            }
            applyEffect("discard", "page")
            return
          }
          const wasRecording =
            effectApplied &&
            matchesActive &&
            (pttRef.current.phase === "locked" ||
              (pttRef.current.phase === "holding" && pttRef.current.armed))
          pttRef.current = initialPtt
          setPttLocked(false)
          lastTapOrigin = null
          if (matchesActive) {
            pttActiveSourceRef.current = null
            pttPendingPageTargetRef.current = undefined
            if (activeTokenlessPageOwner === viewIdRef.current) {
              activeTokenlessPageOwner = null
            }
          }
          if (wasRecording) {
            applyEffect("discard", "page")
          }
        }
        try {
          const maybePromise = chrome.runtime.sendMessage(
            {
              type: "voice.ptt.page_accept",
              targetToken: acceptToken,
              tabId: pageTarget.tabId,
              docId: pageTarget.docId,
              gestureId: pageTarget.gestureId,
              locked: enteredLocked,
              viewId: viewIdRef.current || undefined,
            },
            handleAcceptReply,
          ) as unknown as Promise<unknown> | undefined
          if (maybePromise && typeof maybePromise.then === "function") {
            maybePromise.then(handleAcceptReply, () => {})
          }
        } catch {
          /* */
        }
      }
      if (acceptRejected) return
      effectApplied = true
      applyEffect(next.effect, source)
      // When the originating page drives authoritative timers (`pageAuthoritative`),
      // NEVER arm a competing speculative panel timer that could open mic capture
      // while a short tap's `Up` is delayed in IPC (`R45-P1-05`).
      armTick(next.state.awaitUntil, source, source === "page" && pageAuthoritative)
    }

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && pttRef.current.phase === "locked") {
        e.preventDefault()
        feed("esc", "sidepanel")
        return
      }
      if (!eventMatchesChord(e, chord)) return
      if (e.repeat) return
      e.preventDefault()
      e.stopPropagation()
      feed("down", "sidepanel")
    }

    const onKeyUp = (e: KeyboardEvent) => {
      if (pttRef.current.phase === "idle") return
      if (!isPttReleaseEvent(e, chord)) return
      e.preventDefault()
      feed("up", "sidepanel")
    }

    const onBlur = () => {
      if (pttRef.current.phase === "idle") return
      feed("blur", "sidepanel")
    }

    const onMsg = (msg: {
      type?: string
      kind?: string
      tabId?: number
      targetToken?: string
      eventAt?: number
      pageAuthoritative?: boolean
      freshStart?: boolean
      pageTarget?: VoicePageTarget
    }) => {
      if (msg?.type !== "voice.ptt.from_page") return
      const authoritative = msg.pageAuthoritative === true
      if (msg.kind === "down") {
        feed("down", "page", msg.pageTarget, msg.eventAt, authoritative, msg.freshStart === true)
        return
      }
      if (
        msg.kind === "up" ||
        msg.kind === "blur" ||
        msg.kind === "tick" ||
        msg.kind === "stop_locked"
      ) {
        // When background terminates a gesture (`stop_locked` / `blur`), also clear any
        // lingering `lastTapUpAt` / `lastTapOrigin` on matching-tab sibling views whose
        // `await_double` timer already transitioned to `idle` so an asymmetric view can
        // never misread the next hold as a double-tap (`R56-P1-07`).
        if (
          (msg.kind === "blur" || msg.kind === "stop_locked") &&
          pttActiveSourceRef.current !== "page"
        ) {
          if (
            lastTapOrigin?.source === "page" &&
            (typeof msg.tabId !== "number" || lastTapOrigin.tabId === msg.tabId)
          ) {
            lastTapOrigin = null
            if (pttRef.current.phase === "idle" && pttRef.current.lastTapUpAt != null) {
              pttRef.current = initialPtt
            }
          }
          return
        }
        // Scope page-originated release/blur/tick/stop_locked strictly to the active owning
        // page gesture (`R40-P1-12`, `R45-P1-05`, `R55-P1-07`, `R56-P1-07`).
        if (pttActiveSourceRef.current !== "page") return
        const activeTarget = pttPendingPageTargetRef.current
        if (activeTarget) {
          if (msg.targetToken && activeTarget.targetToken && msg.targetToken !== activeTarget.targetToken) {
            return
          }
          if (typeof msg.tabId === "number" && msg.tabId !== activeTarget.tabId) {
            return
          }
        }
        const evType =
          msg.kind === "blur"
            ? "blur"
            : msg.kind === "tick"
              ? "tick"
              : msg.kind === "stop_locked"
                ? "stop_locked"
                : "up"
        feed(evType, "page", undefined, msg.eventAt, authoritative)
      }
    }
    chrome.runtime.onMessage.addListener(onMsg)

    window.addEventListener("keydown", onKeyDown, true)
    window.addEventListener("keyup", onKeyUp, true)
    window.addEventListener("blur", onBlur)
    return () => {
      chrome.runtime.onMessage.removeListener(onMsg)
      window.removeEventListener("keydown", onKeyDown, true)
      window.removeEventListener("keyup", onKeyUp, true)
      window.removeEventListener("blur", onBlur)
      // Retire any armed PTT gesture, timer, and PTT-owned pending mic permission on
      // hotkey disable/teardown without prematurely settling a superseding composer mic click (`R36-P0-01`, `R49-P1-07`).
      retirePttGesture(true, { hotkeyOnly: true })
    }
  }, [state.dictationHotkeyEnabled, state.dictationHotkeyChord, state.voiceSoundEffects, voicePrivacyOpen, notifyHoldState, retirePttGesture])

  // Hide: feature off | unsupported for selected engine | worker | no thread.
  // Local + no gUM → voice.supported false → hide.
  // Browser + no SpeechRecognition → hide.
  const showVoiceMic =
    voice.supported &&
    state.voiceInputEnabled !== false &&
    !isWorker &&
    !needsThread

  // Disable only for thread/feature gates; local readiness fails open on click → banner.
  const voiceMicDisabled = !voiceAllowStart && !voice.listening && !voice.processing && !voice.refining
  const capturing =
    voice.listening &&
    !voice.processing &&
    voice.listenRemainingMs != null
  const localCapturing = (sttEngine === "local" || sttEngine === "system") && capturing
  const continuousMode = state.voiceDictationMode === "continuous"
  const continuousCapturing = continuousMode && capturing
  // External sends one finished recording; its wait is never a segment gap.
  const continuousProcessing =
    continuousMode && sttEngine !== "external" && voice.processing && voice.listenRemainingMs != null
  const voiceMicTimerLabel =
    localCapturing || continuousCapturing || continuousProcessing
      ? formatListenRemaining(voice.listenRemainingMs!)
      : null
  // External chat dictation is the only engine whose finished recording leaves
  // this computer. While it records, the recording can still be discarded; once
  // the recording has been sent, the next mic click stops waiting for the text.
  const waitingExternal = voice.sttEngine === "external" && voice.processing
  const externalRecording =
    voice.sttEngine === "external" && (voice.phase === "starting" || voice.phase === "listening")
  const processingLabel = waitingExternal ? EXTERNAL_WAITING_CANCEL_HINT : "本机识别中…点击取消"
  const voiceMicLiveStatus = voice.refining
    ? "纠错中…点击取消"
    : continuousProcessing
      ? `本机分段识别中… · 剩余 ${formatListenRemaining(voice.listenRemainingMs!)}`
      : voice.processing
        ? processingLabel
        : continuousCapturing
          ? `连续听写 · 剩余 ${formatListenRemaining(voice.listenRemainingMs!)}`
          : localCapturing
            ? sttEngine === "system"
              ? `系统识别 · 剩余 ${formatListenRemaining(voice.listenRemainingMs!)} · ${SYSTEM_LISTEN_HINT}`
              : localListeningStatusLabel(voice.listenRemainingMs!)
            : null
  const voiceMicTitle = (() => {
    if (state.meetingCaptureActive) return "会议录音进行中，请先结束会议再听写"
    if (threadBusy) return "处理中无法听写"
    if (voice.refining) return "纠错中…点击取消"
    if (continuousProcessing) {
      return `本机分段识别中… · 剩余 ${formatListenRemaining(voice.listenRemainingMs!)}`
    }
    if (voice.processing) return processingLabel
    if (continuousCapturing) {
      return `连续听写中 · 剩余 ${formatListenRemaining(voice.listenRemainingMs!)} · 再点结束`
    }
    if (localCapturing) {
      return sttEngine === "system"
        ? `系统识别 · 剩余 ${formatListenRemaining(voice.listenRemainingMs!)} · ${SYSTEM_LISTEN_HINT}`
        : localListeningStatusLabel(voice.listenRemainingMs!)
    }
    if (voice.listening) return "结束语音输入"
    if (!desktopInputAllowed) return "请先在桌面会议页允许一次聊天听写"
    if (sttEngine === "system" && !companionConnected) {
      return mapLocalSttError("companion_disconnected").message
    }
    if (sttEngine === "local") {
      if (!companionConnected) return mapLocalSttError("companion_disconnected").message
      if (!localModelReady) return mapLocalSttError("model_missing").message
      if (!localBinaryReady) return mapLocalSttError("binary_missing").message
    }
    return "语音输入（听写进草稿）"
  })()

  /** Banner recovery CTA (Task 7): switch browser or open settings. */
  const voiceBannerCta =
    !desktop && (sttEngine === "local" || sttEngine === "system") && voice.banner
      ? localSttBannerCta(voice.errorCode)
      : null

  const handleSwitchBrowserEngine = useCallback(() => {
    // Write path: same dual fence as Settings (SoT §5.3).
    try {
      chrome.runtime.sendMessage({
        type: "voice.model.set_engine",
        engine: "browser",
        source: "settings",
      })
    } catch {
      /* SW missing */
    }
    // Optimistic: so disconnect recovery works before companion ack.
    try {
      chrome.storage.local.set({ lastKnownVoiceEngine: "browser" })
    } catch {
      /* */
    }
    setLastKnownVoiceEngine("browser")
    if (state.voiceModel) {
      dispatch({
        type: "SET_VOICE_MODEL_STATE",
        modelState: { ...state.voiceModel, sttEngine: "browser" },
      })
    }
    voice.dismissBanner()
    setEngineSwitchNote(TOAST_SWITCHED_BROWSER)
  }, [dispatch, state.voiceModel, voice])

  const handleOpenVoiceSettings = useCallback(() => {
    voice.dismissBanner()
    setComposeOpen(false)
    closePanel()
    dispatch({ type: "OPEN_SETTINGS_SECTION", section: "input-dictation-engine" })
  }, [closePanel, dispatch, voice])

  return {
    voice,
    voiceLevel,
    pttLocked,
    voiceCapsuleHint,
    postprocessedBadge,
    voicePrivacyOpen,
    setVoicePrivacyOpen,
    voicePrivacyKind,
    engineSwitchNote,
    setEngineSwitchNote,
    sttEngine,
    showVoiceMic,
    voiceMicDisabled,
    voiceMicTitle,
    voiceMicTimerLabel,
    voiceMicLiveStatus,
    /** Set when the default mic name ("本机识别中，点击取消") would be wrong. */
    voiceMicAriaLabel: waitingExternal ? EXTERNAL_WAITING_CANCEL_HINT : undefined,
    /** True while the external engine records and nothing has been sent yet. */
    externalRecording,
    cancelVoiceRecording: voice.cancelRecording,
    voiceBannerCta,
    handleSwitchBrowserEngine,
    handleOpenVoiceSettings,
  }
}
