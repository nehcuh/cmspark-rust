/**
 * Meeting workbench — Mtg0–Mtg3.
 * SoT: meeting-minutes-design + Mtg3 diarize design.
 * Mtg3: experimental anonymous 发言人N via local feature k-means (NOT identity).
 * Media acquisition begins with an explicit choice in the meeting workbench.
 */

import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react"
import { MeetingTranslation } from "./WorkbenchTranslation"
import { MeetingLocalRecordings } from "./MeetingLocalRecordings"
import { RecentWorkbenchMeetings } from "./RecentWorkbenchMeetings"
import { deleteWorkbenchMeeting } from "../voice/meeting-local-delete"
import { focusWorkbenchCaptureOwner } from "../voice/workbench-capture-owner"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import { meetingSourceRangeLabel, meetingCaptureErrorMessage, meetingCaptureStopLabel } from "../voice/meeting-continuous-pcm"
import { mountMeetingAssistant } from "../voice/meeting-assistant"
import { createPanelMeetingCapture } from "../voice/meeting-panel-continuous"
import { meetingLiveConfirmation, meetingOutboundNotice, meetingStatusAfterEvent, preRecordRetentionNotice, savesPlaybackRecording } from "../voice/meeting-recording-copy"
import { MeetingCaptureNotices, MeetingEndedLine, MeetingPrivacyGate, MeetingSendConfirm } from "./meeting-capture-disclosure"
import { MeetingMinutesDocument, turnTime, type MeetingTurn } from "./MeetingMinutesDocument"
import { MeetingMinutesEditor } from "./MeetingMinutesEditor"
import { meetingReaderStyles } from "./meeting-reader-styles"
import { MeetingVisualReview } from "./MeetingVisualReview"
import type { FrameCaptureStatus } from "../voice/meeting-frame-sampler"
import type { FrameSource } from "../voice/meeting-visual-client"
import { chooseDesktopMeetingInput } from "../voice/meeting-desktop-input"
import { desktopMeetingSurfaceLabel, desktopMeetingSystemAudioNote, type DesktopMeetingMedia, type DesktopMeetingSurface } from "../voice/desktop-meeting-media"
import {
  detectLocalMediaCapture,
} from "../voice/local-stt-detect"
import {
  fileToWavSegments,
  transcribeWavViaStt,
  uint8ToBase64,
} from "../voice/meeting-audio-import"
import { beginMeetingExternalImport, meetingAsrDelivery, meetingAsrError, meetingAsrState, meetingExternalConfirmation, type MeetingAsrDelivery } from "../voice/meeting-external-asr"
import { createMeetingRuntimeChannel } from "../voice/meeting-runtime-channel"
import { prepareMeeting } from "../voice/meeting-preparation"
import {
  loadMeetingTemplate,
  saveMeetingTemplate,
} from "../voice/meeting-template-storage"
import {
  formatMeetingElapsed,
  meetingLiveInterimHint,
  meetingMinutesSendPlan,
  MEETING_DISCONNECT_FINALIZE_MS,
  MEETING_LIVE_HARD_CAP_MS,
  MEETING_LIVE_SOFT_CAP_MS,
  MEETING_MINUTES_GENERATING_LABEL,
  MEETING_MINUTES_WATCHDOG_MS,
  MEETING_NEAR_REALTIME_DEFAULT,
  MEETING_STOP_FAILSAFE_MS,
} from "../voice/meeting-caps"
import {
  meetingDisconnectAction,
  meetingLinkOf,
  meetingRuntimeErrorText,
  meetingStopClickAction,
  meetingStopDrainAction,
  meetingUnmountShouldEnd,
} from "../voice/meeting-capture-stop"
import { formatMeetingDiarizeStatus, mapMeetingDiarizeError } from "../voice/meeting-diarize-copy"
import { desktopGroupCount, diarizeViaEmbeddingUpload, wavToRawPcm } from "../voice/meeting-diarize-upload"
import { mapLocalSttError } from "../voice/error-map"
import {
  createSerialRefineQueue,
  formatMeetingSoftSegmentError,
  isMeetingSoftSegmentBanner,
  requestMeetingSegmentRefine,
} from "../voice/meeting-live-refine"
import { VOICE_PRIVACY_ACK_V2_CLAUSES } from "../voice/privacy-copy"
import { meetingChapters } from "../voice/meeting-chapters"
import { meetingLanguages } from "../voice/meeting-language"
import type { SpeechAdapter } from "../voice/web-speech-adapter"
import { confirmMeetingClose, createMeetingPersistence, saveMeetingMaterials, type PreparedMinutes } from "../voice/meeting-close"
import { readMeetingText } from "../voice/meeting-text-file"
import {
  knowledgeExportConfirmLines,
  knowledgeExportErrorText,
  knowledgeExportSuccessText,
  meetingKnowledgeExportDisabled,
  type PreparedKnowledgeExport,
} from "../voice/meeting-knowledge-export"

/** Format companion transcript lines for textarea (Speaker: text). */
function formatLinesFromMeeting(transcript: any[], canonical = false): string {
  if (!Array.isArray(transcript)) return ""
  const lines = transcript.map(l => {
    const text = typeof l?.text === "string" ? l.text : ""
    const speaker = typeof l?.speaker === "string" ? l.speaker : ""
    const label = canonical ? speaker : speaker.trim()
    return label ? `${label}: ${text}` : text
  })
  return canonical ? lines.join("\n").trim() : lines.filter(Boolean).join("\n\n")
}

type CapturePhase = "idle" | "starting" | "recording" | "processing" | "stopping"

function useMeetingMessages(onMsg: (m: any) => void) {
  useEffect(() => {
    const listener = (msg: any) => {
      if (msg && typeof msg.type === "string" && msg.type.startsWith("meeting.")) {
        onMsg(msg)
      }
      return false
    }
    chrome.runtime.onMessage.addListener(listener)
    return () => chrome.runtime.onMessage.removeListener(listener)
  }, [onMsg])
}

function sendViaRuntime(msg: Record<string, unknown>): void {
  try {
    chrome.runtime.sendMessage(msg)
  } catch {
    /* SW missing */
  }
}

function subscribeVoiceStt(handler: (msg: any) => void): () => void {
  if (typeof chrome === "undefined" || !chrome.runtime?.onMessage) {
    return () => {}
  }
  const listener = (msg: any) => {
    if (msg && typeof msg.type === "string" && msg.type.startsWith("voice.stt.")) {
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

/** #260: imperative one-shot subscribe for meeting.* (upload client state machine). */
function subscribeMeetingRuntime(handler: (msg: any) => void): () => void {
  if (typeof chrome === "undefined" || !chrome.runtime?.onMessage) {
    return () => {}
  }
  const listener = (msg: any) => {
    if (msg && typeof msg.type === "string" && (msg.type.startsWith("meeting.") || msg.type === "error")) {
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

const formatElapsed = formatMeetingElapsed

/** Honest label for what the desktop mix actually contains (never the requested scope). */
function desktopAudioLabel(source: DesktopMeetingMedia["audioSource"]): string {
  return source === "microphone" ? "仅我的麦克风（画面无共享声音）"
    : source === "shared+microphone" ? "共享来源声音和麦克风音频" : "共享来源声音"
}

/** Every desktop selection failure returns the panel to idle so stop/generate stay reachable. */
const DESKTOP_SELECTION_FAILURE_CODES = [
  "capture_cancelled", "desktop_permission_denied", "desktop_no_shared_audio",
  "desktop_no_media", "desktop_selection_failed", "desktop_source_lost", "desktop_recording_unsupported",
]

export function MeetingPanel(props: {
  purpose?: "meeting" | "transcribe"
  active?: boolean
  meetingId?: string
  meetingSelectionRevision?: number
  onMeetingSelected?: (selected: boolean) => void
  onClose: () => void
  onSendToDraft: (text: string, sourceTaints?: number) => void
  registerBeforeClose?: (guard: () => Promise<boolean>) => () => void
}) {
  const { state, dispatch } = useAgentStore()
  const [title, setTitle] = useState("")
  const [transcript, setTranscript] = useState("")
  const [turns, setTurns] = useState<MeetingTurn[]>([])
  const originalTranscript = formatLinesFromMeeting(turns)
  const [view, setView] = useState<"transcript" | "minutes" | "chapters" | "materials">("transcript")
  const [readingOriginal, setReadingOriginal] = useState(true)
  const [focusTurn, setFocusTurn] = useState<number | null>(null)
  const transcriptList = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (focusTurn === null) return
    transcriptList.current?.querySelector<HTMLElement>(`[data-turn-index="${focusTurn}"]`)?.focus()
    setFocusTurn(null)
  }, [focusTurn])
  const [minutesMd, setMinutesMd] = useState("")
  const [minutesDetails, setMinutesDetails] = useState<any>(null)
  const minutesDetailsRef = useRef(minutesDetails)
  minutesDetailsRef.current = minutesDetails
  const [minutesDirty, setMinutesDirty] = useState(false)
  const [failedGenerationMeeting, setFailedGenerationMeeting] = useState<string | null>(null)
  const chapters = minutesMd ? meetingChapters(minutesMd, turns) : []
  const [minutesStale, setMinutesStale] = useState(false)
  const [referenceNotes, setReferenceNotes] = useState("")
  const [referenceName, setReferenceName] = useState("")
  const [referenceStatus, setReferenceStatus] = useState("")
  const [liveTarget, setLiveTarget] = useState<ReturnType<typeof meetingAsrState>>(null)
  const [liveLang, setLiveLang] = useState("system")
  const [inputSource, setInputSource] = useState<"microphone" | "desktop">("microphone")
  const [retainFrames, setRetainFrames] = useState(() => {
    // Key frames are change-sampled (≤240, ≤512 KiB each) and stay on this machine.
    // Keeping them by default is what lets minutes become illustrated; the choice is remembered.
    try { return localStorage.getItem("cmspark-meeting-retain-frames") !== "0" } catch { return true }
  })
  const [frameStatus, setFrameStatus] = useState<FrameCaptureStatus | null>(null)
  const [frameFocus, setFrameFocus] = useState<{ source: FrameSource; serial: number } | null>(null)
  const [includeMicrophone, setIncludeMicrophone] = useState(true)
  const [desktopSource, setDesktopSource] = useState<Exclude<DesktopMeetingSurface, "browser">>("monitor")
  const [desktopSurface, setDesktopSurface] = useState<DesktopMeetingSurface | null>(null)
  const desktopSurfaceRef = useRef<DesktopMeetingSurface | null>(null)
  const [chooseDesktop, setChooseDesktop] = useState<(() => void) | null>(null)
  /** No-shared-audio fallback: resolved only by a real click on one of the two explicit buttons. */
  const [microphoneFallback, setMicrophoneFallback] = useState<((accepted: boolean) => void) | null>(null)
  const fallbackDeclinedRef = useRef(false)
  const [desktopMessage, setDesktopMessage] = useState("")
  const [desktopAudioScope, setDesktopAudioScope] = useState<string | null>(null)
  const desktopAudioScopeRef = useRef<string | null>(null)
  const desktopInput = !!props.purpose && inputSource === "desktop"
  const audioScope = desktopInput ? includeMicrophone ? "共享来源声音和麦克风音频" : "共享来源声音" : "麦克风音频"
  const macSystemAudioNote = desktopMeetingSystemAudioNote(typeof navigator !== "undefined" ? navigator.userAgent : "")
  const updateDesktopSurface = (surface: DesktopMeetingSurface | null) => {
    desktopSurfaceRef.current = surface
    setDesktopSurface(surface)
    if (!surface) { desktopAudioScopeRef.current = null; setDesktopAudioScope(null) }
  }
  const [pendingTarget, setPendingTarget] = useState<{ identity: string; meetingId: string | null; thread: string | null; audioScope: string } | null>(null)
  const startupContext = useRef("")
  const [captureBusy, setCaptureBusy] = useState(false)
  const externalLive = liveTarget?.mode === "external"
  const desktopStream = externalLive && liveTarget?.desktop_remote === true && liveTarget.desktop_live === true
  const [keepAudio, setKeepAudio] = useState(false)
  const [setupRevision, setSetupRevision] = useState(0)
  const [enablingLocal, setEnablingLocal] = useState(false)
  const [liveCorrections, setLiveCorrections] = useState<{ original: string; replacement: string }[]>([])
  const referenceFileRef = useRef<HTMLInputElement | null>(null)
  const referenceNotesRef = useRef("")
  const referenceNameRef = useRef("")
  const referenceDirtyRef = useRef(false)
  const referenceImportRef = useRef<string | null>(null)
  const importControllerRef = useRef<AbortController | null>(null)
  const externalImportActiveRef = useRef(false)
  const mountedRef = useRef(true)
  const recordingEpochRef = useRef(0)
  const generatingRef = useRef(false)
  const minutesRequestRef = useRef<{ id: string; text: string; notes: string; template: string; includeVisual: boolean } | null>(null)
  const [minutesConfirmation, setMinutesConfirmation] = useState<{
    meetingId: string; text: string; notes: string; name: string; template: string; includeVisual: boolean; prepared: PreparedMinutes; expectedRevision: string | null; replacesEdited: boolean
  } | null>(null)
  const [knowledgeConfirm, setKnowledgeConfirm] = useState<{ meetingId: string; prepared: PreparedKnowledgeExport } | null>(null)
  const [knowledgeBusy, setKnowledgeBusy] = useState(false)
  const [knowledgeStatus, setKnowledgeStatus] = useState("")
  const knowledgeExportActiveRef = useRef(false)
  const [meetingId, setMeetingId] = useState<string | null>(null)
  const [confirmDelete, setConfirmDelete] = useState(false)
  useEffect(() => { props.onMeetingSelected?.(!!meetingId) }, [meetingId, props.onMeetingSelected])
  useEffect(() => { setFrameFocus(null); setFrameStatus(null) }, [meetingId])
  const [status, setStatus] = useState<string>("")
  const [endedRetention, setEndedRetention] = useState<{ meetingId: string; text: string } | null>(null)
  const [taskBusy, setBusy] = useState(false)
  const [loadingMeeting, setLoadingMeeting] = useState(false)
  const busy = taskBusy || loadingMeeting
  const restoredMaterials = useRef<{ text: string; notes: string; template: string } | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [closing, setClosing] = useState(false)
  const [closeDraft, setCloseDraft] = useState("")
  const leaveDraftOnce = useRef(false)
  const savingTranscriptRef = useRef(false)
  const saveFinishedRef = useRef<Promise<boolean> | null>(null)
  const persistenceRef = useRef(createMeetingPersistence({
    subscribe: subscribeMeetingRuntime,
    send: (message, callback) => chrome.runtime.sendMessage(message, callback),
  }))
  const [ack, setAck] = useState(false)
  const [capturePhase, setCapturePhase] = useState<CapturePhase>("idle")
  const savedPlaybackRef = useRef(false)
  const [elapsedMs, setElapsedMs] = useState(0)
  const [softCapHint, setSoftCapHint] = useState(false)
  /** P1: progressive hypothesis text (not yet committed to transcript). */
  const [interimText, setInterimText] = useState("")
  const [pendingGenerate, setPendingGenerate] = useState(false)
  /** Mtg2: optional default speaker for STT append / bulk label (manual only). */
  const [defaultSpeaker, setDefaultSpeaker] = useState("")
  const [importStatus, setImportStatus] = useState<string | null>(null)
  const [importApproval, setImportApproval] = useState<{ copy: string; finish: (approved: boolean) => void } | null>(null)
  const textFileRef = useRef<HTMLInputElement | null>(null)
  const audioFileRef = useRef<HTMLInputElement | null>(null)
  const speakerTools = useRef<HTMLDetailsElement>(null)
  const defaultSpeakerRef = useRef("")
  const importAbortRef = useRef(false)
  const importDoneRef = useRef<Promise<boolean> | null>(null)
  /** Skip server→textarea sync while user is typing (dual-review dirty-guard). */
  const transcriptDirtyRef = useRef(false)
  /** #260: per-line raw s16le PCM from last audio import (aligned with append order). */
  const linePcmRef = useRef<Uint8Array[]>([])
  const [diarizeK, setDiarizeK] = useState(0)
  const [autoDiarizeAfterImport, setAutoDiarizeAfterImport] = useState(false)
  /** Optional markdown template for minutes structure (chrome.storage). */
  const [templateMd, setTemplateMd] = useState("")
  const templateMdRef = useRef("")
  // sha256 of the current template (null = default prompt, undefined = not computed yet).
  // The server trims the template before hashing and persists that hash on the minutes, so
  // every surface can tell whether the current template still matches the saved minutes.
  const [templateHash, setTemplateHash] = useState<string | null | undefined>(undefined)
  const [templateLoaded, setTemplateLoaded] = useState(false)
  useEffect(() => {
    let cancelled = false
    // Until the stored template has arrived, "" is "not loaded yet", not "default prompt".
    if (!templateLoaded) { setTemplateHash(undefined); return }
    const text = templateMdRef.current.trim()
    if (!text) { setTemplateHash(null); return }
    void crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)).then(digest => {
      if (!cancelled) setTemplateHash(Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, "0")).join(""))
    }).catch(() => { if (!cancelled) setTemplateHash(undefined) })
    return () => { cancelled = true }
  }, [templateMd, templateLoaded])
  const [includeVisual, setIncludeVisual] = useState(true)
  const includeVisualRef = useRef(true)
  /** After stop: re-run silence-cut / soft paragraph split on full transcript. */
  const [autoSegmentOnStop, setAutoSegmentOnStop] = useState(true)
  const autoSegmentOnStopRef = useRef(true)
  /** Live segment AI refine in flight (opt-in via asrRefinerEnabled). */
  const [refinePending, setRefinePending] = useState(0)

  const adapterRef = useRef<SpeechAdapter | null>(null)
  const continuousRef = useRef<{ actor: ReturnType<typeof createPanelMeetingCapture>; id: string; seen: Set<string>; wanted: number; synced: number; syncing: Promise<void> | null } | null>(null)
  const [continuousStatus, setContinuousStatus] = useState<any>(null)
  const [captureSourceLabel, setCaptureSourceLabel] = useState(meetingSourceRangeLabel(undefined))
  const captureStartRef = useRef<number | null>(null)
  const meetingIdRef = useRef<string | null>(null)
  const phaseRef = useRef<CapturePhase>("idle")
  const wantGenerateRef = useRef(false)
  const transcriptRef = useRef("")
  /** Prevent double meeting.end / finalize. */
  const finalizedRef = useRef(false)
  const finalizingRef = useRef(false)
  const closePendingRef = useRef<Promise<boolean> | null>(null)
  const captureFinishedRef = useRef<((ok: boolean) => void) | null>(null)
  const closeFailureRef = useRef(false)
  const needsClosePersistenceRef = useRef(false)
  const closeMeetingIdRef = useRef<string | null>(null)
  const closeNeedsEndRef = useRef(true)
  const liveTextRef = useRef<string[]>([])
  const cancelStartingRef = useRef(false)
  const requestCloseRef = useRef<() => Promise<boolean>>(async () => true)
  const titleRef = useRef(title)
  const refineGenRef = useRef(0)
  const refineQueueRef = useRef(createSerialRefineQueue())
  const asrRefinerEnabledRef = useRef(false)
  const companionConnectedRef = useRef(false)
  const meetingLinkRef = useRef(meetingLinkOf(undefined))
  /** Companion died after 「结束并生成纪要」: retry when WS is back. */
  const retryGenerateOnReconnectRef = useRef(false)

  meetingIdRef.current = meetingId
  transcriptRef.current = transcript
  referenceNotesRef.current = referenceNotes
  referenceNameRef.current = referenceName
  titleRef.current = title
  phaseRef.current = capturePhase
  defaultSpeakerRef.current = defaultSpeaker
  templateMdRef.current = templateMd
  includeVisualRef.current = includeVisual
  autoSegmentOnStopRef.current = autoSegmentOnStop
  asrRefinerEnabledRef.current = state.asrRefinerEnabled === true

  const companionConnected = state.connectionState === "connected"
  const setup = companionConnected ? prepareMeeting(liveTarget, meetingId, desktopInput, keepAudio, !!transcript.trim()) : null
  const retentionNotice = setup?.retention ?? (desktopStream
    ? "本次麦克风声音将逐段发送到已确认的外部服务。桌面仅保存转写文字，不保存音频。"
    : preRecordRetentionNotice(props.purpose, desktopInput))
  useEffect(() => {
    if (!setup || setup.done || setup.file || desktopInput || setup.stage === "text" || setup.mismatch) setKeepAudio(false)
  }, [!!setup, setup?.stage, setup?.mismatch, desktopInput])
  companionConnectedRef.current = companionConnected
  const meetingLink = meetingLinkOf(state.connectionState)
  meetingLinkRef.current = meetingLink
  const activeModelId = state.voiceModel?.localModelId || "medium"
  const localModelReady = state.voiceModel?.models?.[activeModelId]?.status === "ready"
  const meetingOnDevice = companionConnected && state.voiceModel?.meetingOnDevice === true
  const liveModelReady = localModelReady || meetingOnDevice
  const localBinaryReady = state.voiceModel?.binary?.status === "ready"
  const localEngineReady = (props.purpose && liveTarget?.mode === "local") || state.voiceModel?.sttEngine === "local"
  /** #260: speaker-embedding diarize model (未就绪必须显式引导下载，不静默落回). */
  const diarizeModelReady = state.voiceModel?.diarizeModel?.status === "ready"
  /** P1: near-rt defaults on; honor global voiceRealtimeStreaming toggle. */
  const nearRealtime =
    MEETING_NEAR_REALTIME_DEFAULT &&
    state.voiceRealtimeStreaming !== false &&
    activeModelId !== "large-v3-turbo"
  const localMedia = detectLocalMediaCapture(
    typeof globalThis !== "undefined" ? (globalThis as any) : {},
  )
  const capturing =
    capturePhase === "recording" ||
    capturePhase === "processing" ||
    capturePhase === "starting" ||
    capturePhase === "stopping"

  const setPhase = useCallback((p: CapturePhase) => {
    phaseRef.current = p
    setCapturePhase(p)
  }, [])

  const contextKey = JSON.stringify([props.active !== false, props.meetingId, props.purpose, state.activeThreadId, state.activeThreadSelectionRevision, state.codingHistoryConnectionRevision, liveTarget?.configIdentity, companionConnected, audioScope, desktopSource, retainFrames])
  const currentContext = useRef(contextKey)
  currentContext.current = contextKey
  useEffect(() => {
    setPendingTarget(null)
    if (phaseRef.current === "starting" && startupContext.current !== contextKey) {
      setChooseDesktop(null)
      setMicrophoneFallback(null)
      cancelStartingRef.current = true
      continuousRef.current?.actor.destroy()
      continuousRef.current = null; adapterRef.current = null
      setDesktopMessage("")
      finalizedRef.current = true; setPhase("idle")
      setError("会议或接收方已变化，请重新开始录制。")
      dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })
    }
  }, [contextKey])

  useEffect(() => {
    if (!companionConnected) { setLiveTarget(null); return }
    const channel = createMeetingRuntimeChannel(() => {}, () => setLiveTarget(null))
    const receive = (message: any) => {
      const target = meetingAsrState(message)
      if (target && !channel.closed) setLiveTarget(target)
    }
    const refresh = () => { void channel.request({ type: "meeting.asr.get" }).then(receive).catch(() => {}) }
    chrome.runtime.onMessage.addListener(receive)
    window.addEventListener("focus", refresh)
    refresh()
    return () => {
      channel.destroy()
      chrome.runtime.onMessage.removeListener(receive)
      window.removeEventListener("focus", refresh)
    }
  }, [companionConnected, state.voiceModel?.desktopVoice?.active, setupRevision, meetingId, capturing])

  const openPreparation = async () => {
    const channel = createMeetingRuntimeChannel(() => {}, () => {})
    const before = meetingIdRef.current
    try {
      const reply = await channel.request({ type: "meeting.preparation.open", user_gesture: true })
      if (reply?.type !== "meeting.preparation.opened") throw new Error()
      if (mountedRef.current && before === meetingIdRef.current) setError(null)
    } catch {
      if (mountedRef.current && before === meetingIdRef.current)
        setError("请在桌面完成当前操作，再打开「会议 → Chrome 会议转写」。这里的内容已保留。")
    } finally { channel.destroy() }
  }

  const applySavedMeeting = (saved: any) => {
    // A desktop grant belongs exclusively to the expiring read-only viewer.
    if (saved.desktop_read_only === true) return
    setView(saved.minutes?.raw_md ? "minutes" : "transcript"); setReadingOriginal(true)
    setDesktopMessage("")
    transcriptDirtyRef.current = false; referenceDirtyRef.current = false
    linePcmRef.current = []; setImportStatus(null); setReferenceStatus("")
    setPendingTarget(null); setMinutesConfirmation(null)
    meetingIdRef.current = saved.id; setMeetingId(saved.id)
    setTitle(saved.title || ""); setStatus(saved.status || "")
    const text = formatLinesFromMeeting(saved.transcript || [])
    restoredMaterials.current = { text, notes: saved.reference_notes || "", template: templateMdRef.current }
    transcriptRef.current = text; setTranscript(text)
    setTurns(saved.original_transcript || [])
    setReferenceNotes(saved.reference_notes || ""); setReferenceName(saved.reference_name || "")
    setMinutesMd(saved.minutes?.raw_md || ""); setMinutesDetails(saved.minutes || null)
    setMinutesStale(saved.minutes?.stale === true)
    setCaptureSourceLabel(meetingSourceRangeLabel(saved.capture_summary))
    setContinuousStatus(null); setLiveCorrections([]); setError(null)
  }

  useEffect(() => {
    setLoadingMeeting(false)
    const id = props.meetingId
    if (!id || !companionConnected || meetingIdRef.current === id) return
    if (phaseRef.current !== "idle" || taskBusy || minutesConfirmation || minutesDirty || transcriptDirtyRef.current || referenceDirtyRef.current) {
      setError("请先结束当前操作并保存修改，再打开另一份会议记录。")
      return
    }
    let active = true
    setLoadingMeeting(true)
    void persistenceRef.current.request(id, "meeting.get", "meeting.get_result").then(saved => {
      if (!active || phaseRef.current !== "idle") return
      applySavedMeeting(saved)
    }).catch(() => { if (active) setError("读取会议失败，请重新打开。") })
      .finally(() => { if (active) setLoadingMeeting(false) })
    return () => { active = false }
  }, [props.meetingId, props.meetingSelectionRevision, companionConnected])

  useEffect(() => {
    if (!capturing) return
    const warn = (event: BeforeUnloadEvent) => { event.preventDefault(); event.returnValue = "" }
    const close = () => { continuousRef.current?.actor.destroy() }
    window.addEventListener("beforeunload", warn)
    window.addEventListener("pagehide", close)
    return () => { window.removeEventListener("beforeunload", warn); window.removeEventListener("pagehide", close) }
  }, [capturing])

  useEffect(() => {
    const loaded = restoredMaterials.current
    restoredMaterials.current = null
    // Template changes are tracked against the generation baseline (minutesOptionsChanged),
    // so a template that arrives from storage after the meeting must not mark the minutes stale.
    if (loaded && loaded.text === transcript && loaded.notes === referenceNotes) return
    if (minutesMd) setMinutesStale(true)
  }, [transcript, referenceNotes])

  useEffect(() => {
    try {
      chrome.storage.local.get("meeting_privacy_ack_v1", (r) => {
        if (r.meeting_privacy_ack_v1 === true) setAck(true)
      })
    } catch {
      /* */
    }
  }, [])

  const templateLoadedRef = useRef(false)
  useEffect(() => {
    let cancelled = false
    void loadMeetingTemplate().then((t) => {
      if (cancelled) return
      setTemplateMd(t)
      templateMdRef.current = t
      templateLoadedRef.current = true
      setTemplateLoaded(true) // re-run the hash effect even when the stored template is "" (no text change)
    })
    return () => {
      cancelled = true
    }
  }, [])

  useEffect(() => {
    if (!templateLoadedRef.current) return
    const t = setTimeout(() => {
      saveMeetingTemplate(templateMd)
    }, 300)
    return () => clearTimeout(t)
  }, [templateMd])

  useEffect(() => {
    if (!companionConnected) return
    try {
      chrome.runtime.sendMessage({ type: "voice.model.get_state" })
    } catch {
      /* */
    }
  }, [companionConnected])

  useEffect(() => {
    if (localEngineReady) setEnablingLocal(false)
  }, [localEngineReady])

  useEffect(() => {
    if (!enablingLocal) return
    const listener = (message: any) => {
      if (message.type === "voice.model.error") {
        setEnablingLocal(false)
        setError(message.message || message.error || "本机转写启用失败，请到语音设置检查")
      }
    }
    chrome.runtime.onMessage.addListener(listener)
    const timer = setTimeout(() => { setEnablingLocal(false); setError("尚未确认本机引擎启用，请刷新语音状态后重试") }, 10_000)
    return () => { clearTimeout(timer); chrome.runtime.onMessage.removeListener(listener) }
  }, [enablingLocal])

  useEffect(() => {
    if (!capturing) return
    const id = setInterval(() => {
      if (captureStartRef.current != null) {
        const ms = Date.now() - captureStartRef.current
        setElapsedMs(ms)
        if (ms >= MEETING_LIVE_SOFT_CAP_MS) setSoftCapHint(true)
      }
    }, 250)
    return () => clearInterval(id)
  }, [capturing])

  useEffect(() => {
    dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: capturing })
    return () => {
      dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })
    }
  }, [capturing, dispatch])

  /** Tear down adapter without onEnd (destroy is silent; abort would re-enter finalize). */
  const destroyAdapter = useCallback(() => {
    const a = adapterRef.current
    adapterRef.current = null
    if (!a) return
    try {
      a.destroy()
    } catch {
      /* */
    }
  }, [])

  const appendLocalAndRemote = useCallback(
    (
      chunk: string,
      id: string | null,
      source: "stt" | "asr_refiner" = "stt",
    ) => {
      const t = chunk.trim()
      if (!t) return
      transcriptDirtyRef.current = true
      liveTextRef.current.push(t)
      const sp = defaultSpeakerRef.current.trim().slice(0, 32)
      const display = sp ? `${sp}: ${t}` : t
      if (source === "stt") setTurns(previous => [...previous, { text: t, speaker: sp }])
      setTranscript((prev) => {
        // Live STT: blank-line between segments = smart paragraph boundary
        const next = prev ? `${prev}\n\n${display}` : display
        transcriptRef.current = next
        return next
      })
      if (id) {
        void persistenceRef.current.write(id, "meeting.append_transcript", {
          text: t,
          source,
          speaker: sp || undefined,
        })
      }
    },
    [],
  )

  /**
   * Commit raw STT immediately; optional ADR-024 corrections stay separate.
   * Serial queue preserves suggestion order without blocking original text.
   * Pin meeting id at enqueue so late refine never appends to a newer meeting (Pi nit).
   */
  const commitLiveSegment = useCallback(
    (finalChunk: string, meetingIdForAppend: string, append = true) => {
      const raw = finalChunk.trim()
      if (!raw) return
      const pinnedId = meetingIdForAppend
      const prior = transcriptRef.current
      const epoch = recordingEpochRef.current
      if (append) appendLocalAndRemote(raw, pinnedId, "stt")
      if (!asrRefinerEnabledRef.current || assistant.current?.handlesRefinement()) return
      refineGenRef.current += 1
      const gen = refineGenRef.current
      const sid = `mtg-refine-${pinnedId}-${gen}`
      setRefinePending((n) => n + 1)
      void refineQueueRef.current
        .enqueue(async () => {
          if (!mountedRef.current || meetingIdRef.current !== pinnedId || recordingEpochRef.current !== epoch) return
          const { text, refined } = await requestMeetingSegmentRefine({
            sessionId: sid,
            refineGen: gen,
            text: raw,
            priorTranscript: prior,
          })
          if (refined && mountedRef.current && meetingIdRef.current === pinnedId && recordingEpochRef.current === epoch) {
            setLiveCorrections(previous => [...previous, { original: raw, replacement: text }].slice(-20))
          }
        })
        .finally(() => {
          if (mountedRef.current) setRefinePending((n) => Math.max(0, n - 1))
        })
    },
    [appendLocalAndRemote],
  )

  /**
   * Fire minutes job or defer until Companion is back.
   * Product adversary B1: dropped WS send used to leave 「生成中…」 forever.
   */
  const sendMinutesJob = useCallback((id: string | null, silenceCut = false) => {
    setFailedGenerationMeeting(null)
    if (generatingRef.current) return
    if (meetingMinutesSendPlan(companionConnectedRef.current) === "defer-reconnect") {
      retryGenerateOnReconnectRef.current = true
      setBusy(false)
      setPendingGenerate(false)
      setError(
        (prev) =>
          prev ||
          "桌面端未连接。转写已保留，重连后可查看纪要接收方并确认。",
      )
      return
    }
    retryGenerateOnReconnectRef.current = false
    minutesRequestRef.current = null
    generatingRef.current = true
    setBusy(true)
    const snapshot = { text: transcriptRef.current, notes: referenceNotesRef.current, name: referenceNameRef.current,
      template: templateMdRef.current, includeVisual: includeVisualRef.current,
      expectedRevision: (minutesDetailsRef.current?.revision ?? null) as string | null, replacesEdited: false }
    void (async () => {
      if (!snapshot.text.trim()) throw new Error("尚无识别文字；请先完成录音、导入录音或填写转写")
      let owner = id
      if (!owner) {
        const created = await persistenceRef.current.create({ title: titleRef.current || undefined })
        const createdId: unknown = created.id
        if (typeof createdId !== "string" || !createdId) throw new Error("未能核对新建会议，未开始生成纪要。")
        owner = createdId
        setMeetingId(createdId)
        meetingIdRef.current = createdId
      }
      const saved = await saveMeetingMaterials({ id: owner, text: snapshot.text, referenceNotes: snapshot.notes,
        referenceName: snapshot.name, persistence: persistenceRef.current, silenceCut, expectedRevision: snapshot.expectedRevision,
        writeTranscript: transcriptDirtyRef.current || silenceCut, writeReference: referenceDirtyRef.current })
      if (!mountedRef.current || meetingIdRef.current !== owner) return
      const savedText = formatLinesFromMeeting(saved.transcript, true)
      if (transcriptRef.current === snapshot.text) {
        transcriptRef.current = savedText
        transcriptDirtyRef.current = false
        setTranscript(savedText)
      }
      referenceDirtyRef.current = referenceNotesRef.current !== snapshot.notes || referenceNameRef.current !== snapshot.name
      if (!referenceDirtyRef.current) {
        referenceNotesRef.current = saved.reference_notes ?? ""; setReferenceNotes(referenceNotesRef.current)
        referenceNameRef.current = saved.reference_name ?? ""; setReferenceName(referenceNameRef.current)
      }
      snapshot.text = savedText; snapshot.notes = saved.reference_notes ?? ""; snapshot.name = saved.reference_name ?? ""
      snapshot.expectedRevision = saved.minutes?.revision ?? null
      snapshot.replacesEdited = !!saved.minutes?.edited_at
      setMinutesDetails(saved.minutes ?? null); setMinutesMd(saved.minutes?.raw_md ?? "")
      setMinutesStale(saved.minutes?.stale === true)
      if (!transcriptDirtyRef.current && !referenceDirtyRef.current) {
        restoredMaterials.current = { text: savedText, notes: snapshot.notes, template: snapshot.template }
      }
      setReferenceStatus(referenceDirtyRef.current ? "笔记已修改，尚未保存" : "参考笔记已保存")
      const prepared = await persistenceRef.current.prepareMinutes(owner, {
        text: snapshot.text, reference_notes: snapshot.notes, reference_name: snapshot.name,
        template_md: snapshot.template || undefined, include_visual: snapshot.includeVisual,
        expected_revision: snapshot.expectedRevision,
      })
      if (!mountedRef.current) return
      if (meetingIdRef.current !== owner || closePendingRef.current || !generatingRef.current) return
      const request = { meetingId: owner, ...snapshot, prepared }
      if (!snapshot.replacesEdited && assistant.current?.useRecordingScope(prepared.recording_scope)) sendConfirmedMinutes(request)
      else setMinutesConfirmation(request)
    })().catch(cause => {
      setFailedGenerationMeeting(meetingIdRef.current)
      generatingRef.current = false
      setBusy(false)
      setPendingGenerate(false)
      setError(cause instanceof Error ? cause.message : "未能保存材料或核对接收方，未开始生成纪要")
    })
  }, [])

  function acceptMinutesSnapshot(saved: any, refreshMaterials: boolean) {
    if (saved.id !== meetingIdRef.current) return
    setMinutesDetails(saved.minutes ?? null); setMinutesMd(saved.minutes?.raw_md ?? "")
    setMinutesStale(!!saved.minutes && (saved.minutes.stale || transcriptDirtyRef.current || referenceDirtyRef.current ||
      (templateHash !== undefined && templateHash !== (saved.minutes.template_sha256 ?? null)) || includeVisualRef.current !== (saved.minutes.include_visual !== false)))
    if (!refreshMaterials) return
    if (!transcriptDirtyRef.current) {
      transcriptRef.current = formatLinesFromMeeting(saved.transcript); setTranscript(transcriptRef.current)
    }
    if (!referenceDirtyRef.current) {
      referenceNotesRef.current = saved.reference_notes ?? ""; setReferenceNotes(referenceNotesRef.current)
      referenceNameRef.current = saved.reference_name ?? ""; setReferenceName(referenceNameRef.current)
    }
    restoredMaterials.current = { text: transcriptRef.current, notes: referenceNotesRef.current, template: templateMdRef.current }
  }

  const cancelMinutesConfirmation = () => {
    setMinutesConfirmation(null)
    generatingRef.current = false
    setBusy(false)
  }

  const knowledgeFailure = (cause: unknown) => {
    const code = cause && typeof cause === "object" && "code" in cause ? String((cause as { code?: unknown }).code || "") : ""
    setKnowledgeStatus("")
    setError(knowledgeExportErrorText(code, cause instanceof Error ? cause.message : ""))
  }

  const startKnowledgeExport = () => {
    const id = meetingIdRef.current
    if (!id || knowledgeExportActiveRef.current || meetingKnowledgeExportDisabled({
      minutes: !!minutesMd, transcript: !!transcriptRef.current.trim(), busy: busy || knowledgeBusy || capturing, connected: companionConnectedRef.current,
    })) return
    knowledgeExportActiveRef.current = true
    setKnowledgeBusy(true)
    setError(null)
    setKnowledgeStatus("")
    void persistenceRef.current.prepareKnowledgeExport(id).then(prepared => {
      if (!mountedRef.current || meetingIdRef.current !== id) return
      setKnowledgeConfirm({ meetingId: id, prepared })
    }).catch(knowledgeFailure).finally(() => {
      knowledgeExportActiveRef.current = false
      if (mountedRef.current) setKnowledgeBusy(false)
    })
  }

  const confirmKnowledgeExport = () => {
    const request = knowledgeConfirm
    if (!request || knowledgeExportActiveRef.current) return
    setKnowledgeConfirm(null)
    if (!companionConnectedRef.current || meetingIdRef.current !== request.meetingId) {
      setError(knowledgeExportErrorText("minutes_consent_changed", "会议或连接已变化"))
      return
    }
    knowledgeExportActiveRef.current = true
    setKnowledgeBusy(true)
    setError(null)
    void persistenceRef.current.exportKnowledge(request.meetingId, request.prepared.consent_token).then(saved => {
      if (!mountedRef.current || meetingIdRef.current !== request.meetingId) return
      setKnowledgeStatus(knowledgeExportSuccessText(saved.doc_name))
      setError(null)
    }).catch(knowledgeFailure).finally(() => {
      knowledgeExportActiveRef.current = false
      if (mountedRef.current) setKnowledgeBusy(false)
    })
  }

  const confirmMinutes = () => sendConfirmedMinutes(minutesConfirmation)
  function sendConfirmedMinutes(request: typeof minutesConfirmation) {
    if (!request || minutesRequestRef.current) return
    setMinutesConfirmation(null)
    if (!companionConnectedRef.current || meetingIdRef.current !== request.meetingId ||
        transcriptRef.current !== request.text || referenceNotesRef.current !== request.notes ||
        referenceNameRef.current !== request.name || templateMdRef.current !== request.template ||
        includeVisualRef.current !== request.includeVisual || (minutesDetailsRef.current?.revision ?? null) !== request.expectedRevision) {
      cancelMinutesConfirmation()
      setError("会议材料或连接已变化。请重新查看接收方和发送范围。")
      return
    }
    const id = `meeting-minutes-${crypto.randomUUID()}`
    minutesRequestRef.current = { id, text: request.text, notes: request.notes, template: request.template, includeVisual: request.includeVisual }
    setPendingGenerate(true)
    const reportUnconfirmed = () => {
      if (!mountedRef.current || minutesRequestRef.current?.id !== id) return
      minutesRequestRef.current = null
      generatingRef.current = false
      setPendingGenerate(false)
      setBusy(false)
      setError("未确认纪要请求结果，材料已保存。请先核对该会议，再决定是否重试。")
    }
    try {
      chrome.runtime.sendMessage({ type: "meeting.generate_minutes", v: 1, id, meeting_id: request.meetingId,
        text: request.text, reference_notes: request.notes, reference_name: request.name,
        template_md: request.template || undefined, include_visual: request.includeVisual, consent_token: request.prepared.consent_token,
        expected_revision: request.expectedRevision,
        ...(request.prepared.material.selected?.length ? { selected_confirmed: request.prepared.material.selected.length } : {}),
        ...(request.prepared.material.visual_frames !== undefined
          ? { visual_frames_confirmed: request.prepared.material.visual_frames } : {}) }, reply => {
        if (chrome.runtime.lastError || reply?.ok === false || reply?.sent === false) reportUnconfirmed()
      })
    } catch { reportUnconfirmed() }
  }

  /**
   * End server session + tear down adapter. Idempotent via finalizedRef.
   * Optional correction suggestions never delay end / silence-cut / minutes.
   */
  const finalizeCapture = useCallback(
    (opts: { generate: boolean; id: string | null }) => {
      if (finalizedRef.current) return
      finalizedRef.current = true
      finalizingRef.current = true
      captureStartRef.current = null
      setPhase("idle")
      setSoftCapHint(false)
      destroyAdapter()
      continuousRef.current = null
      dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })

      const id = opts.id || meetingIdRef.current
      const wantGenerate = opts.generate
      const wantSegment = autoSegmentOnStopRef.current

      void (async () => {
        // Original recognition is already appended; optional suggestions never
        // delay finalization or change the source used to generate minutes.
        if (id && !closePendingRef.current) {
          await persistenceRef.current.waitForWrites(id)
          await persistenceRef.current.request(id, "meeting.end", "meeting.ended")
        }
        // Generation saves and segments in one acknowledged operation. The
        // stop-only path also waits for the actual cut receipt, never a timer.
        if (!wantGenerate && wantSegment && id && transcriptRef.current.trim() && !closePendingRef.current) {
          const cut = await persistenceRef.current.request(id, "meeting.apply_silence_cut", "meeting.updated", { text: transcriptRef.current })
          transcriptRef.current = formatLinesFromMeeting(cut.transcript)
          setTranscript(transcriptRef.current)
        }
        if (wantGenerate) {
          sendMinutesJob(id, wantSegment)
        }
      })().catch(cause => {
        closeFailureRef.current = true
        setBusy(false)
        setPendingGenerate(false)
        setError(cause instanceof Error ? cause.message : "结束会议未确认；转写已保留，请保存后重试")
      }).finally(() => {
        finalizingRef.current = false
        captureFinishedRef.current?.(!closeFailureRef.current)
        captureFinishedRef.current = null
      })
    },
    [destroyAdapter, dispatch, sendMinutesJob, setPhase],
  )

  // Companion restart mid-window used to leave phase=stopping forever
  // (adapter awaited a voice.stt.end ACK that never arrived). Force-finalize.
  // Continuous capture has the same drain cap: abort, then finalize.
  useEffect(() => {
    if (meetingStopDrainAction({ phase: capturePhase, elapsedMs: 0 }) !== "wait") return
    const startedAt = Date.now()
    const t = setTimeout(() => {
      const action = meetingStopDrainAction({
        phase: phaseRef.current,
        elapsedMs: Math.max(MEETING_STOP_FAILSAFE_MS, Date.now() - startedAt),
      })
      if (action !== "abort-and-finalize" || finalizedRef.current) return
      closeFailureRef.current = true
      setError((prev) => prev || "结束超时：已停止录制。可基于已有转写生成纪要")
      const gen = wantGenerateRef.current
      wantGenerateRef.current = false
      try { continuousRef.current?.actor.abort() } catch { /* */ }
      try { adapterRef.current?.abort() } catch { /* */ }
      finalizeCapture({ generate: gen, id: meetingIdRef.current })
    }, MEETING_STOP_FAILSAFE_MS)
    return () => clearTimeout(t)
  }, [capturePhase, finalizeCapture])

  // Debounced disconnect: WS auth blips (~1s) must not kill capture; a real
  // Companion death must not leave 「正在听」. Continuous capture uses the same
  // 5s grace. `connecting` is not a loss; reconnect within the grace cancels it.
  useEffect(() => {
    if (meetingDisconnectAction({ link: meetingLinkRef.current, phase: phaseRef.current, elapsedMs: 0 }) !== "wait") return
    const startedAt = Date.now()
    const t = setTimeout(() => {
      const action = meetingDisconnectAction({
        link: meetingLinkRef.current,
        phase: phaseRef.current,
        elapsedMs: Math.max(MEETING_DISCONNECT_FINALIZE_MS, Date.now() - startedAt),
      })
      if (action !== "finalize" || finalizedRef.current) return
      closeFailureRef.current = true
      setError((prev) => prev || "桌面端断开，已停止录制。可基于已有转写生成纪要")
      const gen = wantGenerateRef.current
      wantGenerateRef.current = false
      try { continuousRef.current?.actor.abort() } catch { /* */ }
      finalizeCapture({ generate: gen, id: meetingIdRef.current })
    }, MEETING_DISCONNECT_FINALIZE_MS)
    return () => clearTimeout(t)
  }, [meetingLink, capturePhase, finalizeCapture])

  useEffect(() => {
    if (!companionConnected) return
    if (!retryGenerateOnReconnectRef.current) return
    if (phaseRef.current !== "idle") return
    retryGenerateOnReconnectRef.current = false
    sendMinutesJob(meetingIdRef.current)
  }, [companionConnected, sendMinutesJob])

  useEffect(() => {
    if (!pendingGenerate) return
    const baselineRevision = minutesDetailsRef.current?.revision ?? null
    const baselineGeneratedAt = minutesDetailsRef.current?.generated_at ?? null
    const t = setTimeout(() => {
      minutesRequestRef.current = null
      setPendingGenerate(false)
      generatingRef.current = false
      setBusy(false)
      retryGenerateOnReconnectRef.current = false
      const id = meetingIdRef.current
      if (id && companionConnectedRef.current) {
        void persistenceRef.current.request(id, "meeting.get", "meeting.get_result").then((saved: any) => {
          if (!mountedRef.current || meetingIdRef.current !== id) return
          const savedRev = saved?.minutes?.revision ?? null
          const savedGenAt = saved?.minutes?.generated_at ?? null
          const hasFreshMinutes = Boolean(saved?.minutes?.raw_md) && (
            savedRev !== baselineRevision || savedGenAt !== baselineGeneratedAt
          )
          if (hasFreshMinutes) {
            applySavedMeeting(saved)
            setError("")
          }
        }).catch(() => { /* best-effort reconcile */ })
      }
      setError((prev) => prev || "尚未收到纪要结果。转写已保留，请改用「仅转写生成」或减少画面材料，核对会议后再决定是否重试。")
    }, MEETING_MINUTES_WATCHDOG_MS)
    return () => clearTimeout(t)
  }, [pendingGenerate])

  const assistantRoot = useRef<HTMLElement>(null)
  const assistant = useRef<ReturnType<typeof mountMeetingAssistant> | null>(null)
  const assistantChannel = useRef<ReturnType<typeof createMeetingRuntimeChannel> | null>(null)
  useEffect(() => () => {
    assistant.current?.destroy()
    assistantChannel.current?.destroy()
    assistantChannel.current = null
    assistant.current = null
  }, [])
  useEffect(() => {
    if (!assistantRoot.current || !companionConnected) return
    const openChannel = () => {
      if (assistantChannel.current && !assistantChannel.current.closed) return assistantChannel.current
      assistantChannel.current?.destroy()
      assistantChannel.current = createMeetingRuntimeChannel(
        () => {},
        () => assistant.current?.stopped(),
        { disconnectGraceMs: MEETING_DISCONNECT_FINALIZE_MS },
      )
      return assistantChannel.current
    }
    openChannel()
    if (assistant.current) return
    const widget = mountMeetingAssistant(assistantRoot.current, (type, id, fields) =>
      openChannel().request({ type, meeting_id: id, ...fields }, fields.action === "run" ? 130_000 : 15_000), async () => {
        if (meetingIdRef.current) return meetingIdRef.current
        const saved = await persistenceRef.current.create({ title: titleRef.current || undefined })
        if (!mountedRef.current || (meetingIdRef.current && meetingIdRef.current !== saved.id)) throw new Error("会议已变化")
        meetingIdRef.current = saved.id; setMeetingId(saved.id)
        return saved.id
      }, setMinutesStale)
    assistant.current = widget
    widget.selectMeeting(meetingIdRef.current || "")
  }, [companionConnected])
  useEffect(() => { assistant.current?.selectMeeting(meetingId || "") }, [meetingId])
  const startContinuousCapture = (id: string, speaker: string, liveAsr: string) => {
    destroyAdapter()
    setFrameStatus(null)
    const owner = { actor: null as unknown as ReturnType<typeof createPanelMeetingCapture>, id,
      seen: new Set<string>(), wanted: 0, synced: -1, syncing: null as Promise<void> | null }
    continuousRef.current = owner
    closeMeetingIdRef.current = id
    const current = () => mountedRef.current && continuousRef.current === owner && meetingIdRef.current === id
    const syncSaved = (): Promise<void> => {
      if (owner.syncing) return owner.syncing
      owner.syncing = (async () => {
        do {
          const target = owner.wanted
          const meeting = await persistenceRef.current.request(id, "meeting.get", "meeting.get_result")
          if (!current()) return
          const fresh = (meeting.original_transcript || []).filter((line: any) => line.segment_id && !owner.seen.has(line.segment_id))
          for (const line of fresh) {
            owner.seen.add(line.segment_id)
            const display = formatLinesFromMeeting([line])
            if (!display) continue
            const next = transcriptRef.current ? `${transcriptRef.current}\n\n${display}` : display
            transcriptRef.current = next; setTranscript(next)
            transcriptDirtyRef.current = true
            commitLiveSegment(line.text, id, false)
          }
          assistant.current?.update((meeting.original_transcript || []).length)
          setTurns(meeting.original_transcript || [])
          setCaptureSourceLabel(meetingSourceRangeLabel(meeting.capture_summary))
          setStatus(meeting.status || "")
          owner.synced = target
        } while (current() && owner.synced < owner.wanted)
      })().finally(() => { owner.syncing = null })
      return owner.syncing
    }
    savedPlaybackRef.current = setup ? setup.canSave : !desktopStream && savesPlaybackRecording(props.purpose, desktopInput)
    setEndedRetention(null)
    owner.actor = createPanelMeetingCapture({ meetingId: id, modelId: activeModelId, lang: liveLang, speaker, liveAsr, meetingOnDevice,
      saveRecording: savedPlaybackRef.current,
      desktop: desktopInput ? {
        select: (signal, store) => chooseDesktopMeetingInput(signal, includeMicrophone, desktopSource, choose => {
          if (!current()) return
          setDesktopMessage(desktopSource === "monitor"
            ? macSystemAudioNote
              ? "系统选择器将默认显示整个桌面；macOS 整屏共享不含系统声音，选择后可显式改用「仅画面+我的麦克风」。"
              : "系统选择器将默认显示整个桌面；请选择一台显示器并共享系统声音。"
            : macSystemAudioNote
              ? "请在系统选择器中选择指定窗口；macOS 窗口共享不含系统声音，选择后可显式改用「仅画面+我的麦克风」。"
              : "请在系统选择器中选择指定窗口，并勾选共享声音。")
          setChooseDesktop(() => () => {
            if (signal.aborted || !current() || currentContext.current !== startupContext.current) return
            setChooseDesktop(null)
            setDesktopMessage("正在等待系统共享授权与实际来源…")
            choose()
          })
        }, includeMicrophone ? answer => {
          // No shared audio track: offer an explicit choice. getUserMedia runs only
          // after a real click on「仅画面+我的麦克风」; declining cancels for re-selection.
          if (!current()) { answer(false); return }
          setChooseDesktop(null)
          setDesktopMessage("所选画面没有共享声音。可显式选择仅录制画面和我的麦克风（不含对方声音），或取消后重新选择。")
          setMicrophoneFallback(() => answer)
        } : undefined, store).then(media => {
          if (current()) {
            updateDesktopSurface(media.surface)
            const scope = desktopAudioLabel(media.audioSource)
            desktopAudioScopeRef.current = scope
            setDesktopAudioScope(scope)
            setDesktopMessage(media.audioSource === "microphone"
              ? `系统已确认实际来源：${desktopMeetingSurfaceLabel(media.surface)}。本次仅录制画面和我的麦克风，不含对方声音。正在准备录制…`
              : `系统已确认实际来源：${desktopMeetingSurfaceLabel(media.surface)}。正在准备录制…`)
          }
          return media
        }),
        report: message => { if (current()) setDesktopMessage(message) },
        onFrameStatus: retainFrames ? value => { if (current()) setFrameStatus(value) } : undefined,
      } : undefined,
      canAcquire: () => current() && currentContext.current === startupContext.current,
      onStarted: meeting => {
        if (!current()) return
        assistant.current?.started(id, meeting.capture_epoch)
        assistant.current?.update((meeting.original_transcript || []).length)
        for (const line of meeting.original_transcript || []) if (line.segment_id) owner.seen.add(line.segment_id)
        setStatus(meeting.status || "recording")
      },
      onStart: () => {
        if (!current()) return
        if (desktopInput) {
          const actual = desktopSurfaceRef.current
          const scope = desktopAudioScopeRef.current ?? audioScope
          setDesktopMessage(`${actual ? `正在录制实际来源：${desktopMeetingSurfaceLabel(actual)}` : "正在录制系统已确认的画面"}，并将${scope}用于实时转写。`)
        }
        captureStartRef.current = Date.now(); setElapsedMs(0); setPhase("recording")
      },
      onStopped: () => {
        if (!current()) return
        assistant.current?.stopped()
        if (desktopInput) setDesktopMessage("桌面采集已停止，正在保存视频和整理已收到的音频…")
        captureStartRef.current = null; setPhase("stopping")
      },
      onStatus: status => {
        if (!current()) return
        setContinuousStatus(status)
        owner.wanted = Math.max(owner.wanted, status.committed_end || 0)
        if (owner.synced < owner.wanted) void syncSaved().catch(() => { if (current()) setError("原稿已在服务端保存；本地刷新未确认，请重试读取") })
      },
      onError: code => {
        if (!current()) return
        assistant.current?.stopped()
        closeFailureRef.current = true; wantGenerateRef.current = false
        setChooseDesktop(null)
        setMicrophoneFallback(null)
        if (desktopInput) updateDesktopSurface(null)
        setCaptureBusy(code === "capture_busy")
        if (code === "recording_not_approved") setError("请在桌面会议页单独允许保存本次麦克风录音，或选择仅转写。")
        else if (code === "desktop_recording_unsupported") setError("当前桌面版暂不支持保存扩展录屏，请改用麦克风录音或仅转写。")
        else setError(code.startsWith("external_") ? meetingAsrError(code) : meetingCaptureErrorMessage(code))
        if (desktopInput && code === "capture_cancelled") {
          setDesktopMessage(fallbackDeclinedRef.current ? "已取消本次选择。请重新选择共享来源并勾选共享声音，或改用仅麦克风。" : "")
          fallbackDeclinedRef.current = false
        }
        if (desktopInput && code === "network_unknown") setDesktopMessage("连接已中断，录屏已停止。已写入的视频可在本场会议材料中查看。")
        if (code !== "desktop_video_partial" && (code === "network_unknown" || code === "contract_unavailable" || DESKTOP_SELECTION_FAILURE_CODES.includes(code) || phaseRef.current === "starting")) {
          finalizeCapture({ generate: false, id })
        }
      },
      onEnd: status => {
        if (!current()) return
        setChooseDesktop(null)
        setMicrophoneFallback(null)
        if (desktopInput) updateDesktopSurface(null)
        owner.wanted = Math.max(owner.wanted, status.committed_end || 0)
        if (status.completion?.outcome !== "complete") {
          closeFailureRef.current = true; wantGenerateRef.current = false
          setError(status.stop_reason === "startup_timeout" ? "识别启动超时。已停止采集并保留开头两秒，请检查服务后重试。" :
            status.code?.startsWith("external_") ? meetingAsrError(status.code) + " 已保存前缀保留。" : "录制提前停止或取消；已保存前缀保留，未处理范围不属于完整转写。")
        }
        void syncSaved().then(() => {
          if (!current()) return
          const generate = wantGenerateRef.current; wantGenerateRef.current = false
          finalizeCapture({ generate, id })
          continuousRef.current = null
        }).catch(() => { if (current()) { closeFailureRef.current = true; setError("服务端已结束，本地原稿刷新未确认；请重试读取"); finalizeCapture({ generate: false, id }) } })
      },
    })
    adapterRef.current = { start() { void owner.actor.start() }, stop() { void owner.actor.stop() }, abort() { void owner.actor.abort() }, destroy() { owner.actor.destroy() } }
    adapterRef.current.start()
  }

  // Unmount / ContextPanelHost 收起: always end server session if still capturing
  // (destroy() is silent and would otherwise leave status=recording — dual-review nit).
  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      const id = meetingIdRef.current
      importAbortRef.current = true
      importControllerRef.current?.abort()
      captureFinishedRef.current?.(false)
      captureFinishedRef.current = null
      if (meetingUnmountShouldEnd({
        finalized: finalizedRef.current, meetingId: id, phase: phaseRef.current, continuous: continuousRef.current != null,
      })) {
        finalizedRef.current = true
        try { continuousRef.current?.actor.abort() } catch { /* */ }
        try { adapterRef.current?.abort() } catch { /* */ }
        sendViaRuntime({ type: "meeting.end", v: 1, id })
      }
      destroyAdapter()
      continuousRef.current = null
      dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })
    }
  }, [destroyAdapter, dispatch])

  const onMsg = useCallback(
    (msg: any) => {
      if (msg.type === "meeting.live.delta") { assistant.current?.event(msg); return }
      const owner = continuousRef.current
      if (owner && msg.type === "meeting.error") {
        if (!msg.meeting?.id || msg.meeting.id === owner.id) setError(meetingRuntimeErrorText(msg))
        return
      }
      if (owner && ((msg.meeting?.id && msg.meeting.id !== owner.id) || msg.type === "meeting.started")) return
      if (msg.meeting?.id === meetingIdRef.current) setCaptureSourceLabel(meetingSourceRangeLabel(msg.meeting.capture_summary))
      if (msg.meeting?.id === meetingIdRef.current && Array.isArray(msg.meeting.original_transcript) &&
          phaseRef.current === "idle" && !persistenceRef.current.hasUnconfirmedWrites(msg.meeting.id)) {
        setTurns(msg.meeting.original_transcript)
      }
      // This explicit Begin actor owns its q1 responses; late actors cannot retarget the panel.
      if (typeof msg.id === "string" && msg.id.startsWith("meeting-pcm-")) return
      // Correlated persistence operations own their errors and busy lifecycle.
      // An append failure is recoverable text, not a failed PCM finalization.
      if (typeof msg.id === "string" && msg.id.startsWith("meeting-rpc-") &&
          (msg.type === "meeting.updated" || msg.type === "meeting.error" || msg.type === "meeting.created" ||
           msg.type === "meeting.imported" || msg.type === "meeting.diarized")) return
      if (msg.type === "meeting.created" && msg.meeting) {
        setTurns(msg.meeting.original_transcript || [])
        setMeetingId(msg.meeting.id)
        setTitle(msg.meeting.title || "")
        setStatus(msg.meeting.status || "draft")
        if (!savingTranscriptRef.current && !generatingRef.current) setBusy(false)
      }
      if (msg.type === "meeting.started" && msg.meeting) {
        setTurns(msg.meeting.original_transcript || [])
        setMeetingId(msg.meeting.id)
        meetingIdRef.current = msg.meeting.id
        setTitle(msg.meeting.title || titleRef.current)
        setStatus(msg.meeting.status || "recording")
        if (cancelStartingRef.current) {
          cancelStartingRef.current = false
          closeMeetingIdRef.current = msg.meeting.id
          finalizedRef.current = false
          finalizeCapture({ generate: false, id: msg.meeting.id })
        } else if (phaseRef.current === "starting") {
          setError("旧会议开始回执不能启动连续录制；请重新显式开始")
        }
      }
      if (msg.type === "meeting.ended" && msg.meeting) {
        setMeetingId(msg.meeting.id)
        const raw = msg.meeting.status || "ready"
        const next = meetingStatusAfterEvent(
          { status: raw, endedRetention: null },
          { type: "meeting.ended", meetingId: msg.meeting.id, status: raw, audioDeleted: msg.audio_deleted === true },
          savedPlaybackRef.current,
        )
        setStatus(next.status)
        setEndedRetention(next.endedRetention)
      }
      if (msg.type === "meeting.updated" && msg.meeting) {
        if (msg.meeting.id !== meetingIdRef.current) return
        setMeetingId(msg.meeting.id)
        const nextStatus = msg.meeting.status
        setEndedRetention(current => meetingStatusAfterEvent(
          { status: typeof nextStatus === "string" ? nextStatus : "", endedRetention: current },
          { type: "meeting.updated", meetingId: msg.meeting.id, status: typeof nextStatus === "string" ? nextStatus : "" },
          savedPlaybackRef.current,
        ).endedRetention)
        setStatus(nextStatus)
        // Only push server transcript when explicit cut/import ops or textarea not dirty.
        // During live capture, local appends own the textarea — a stale
        // meeting.updated (append N-1 arriving after local N) used to flicker
        // or drop the newest line.
        const live =
          phaseRef.current === "recording" ||
          phaseRef.current === "processing" ||
          phaseRef.current === "starting" ||
          phaseRef.current === "stopping"
        const forceSync = msg.cut === true && !persistenceRef.current.hasUnconfirmedWrites(msg.meeting.id)
        if (
          Array.isArray(msg.meeting.transcript) &&
          msg.meeting.transcript.length > 0 &&
          (forceSync || (!transcriptDirtyRef.current && !live))
        ) {
          const formatted = formatLinesFromMeeting(msg.meeting.transcript)
          if (formatted) {
            setTranscript(formatted)
            transcriptRef.current = formatted
            if (forceSync) transcriptDirtyRef.current = false
          }
        }
        if (msg.meeting.minutes?.raw_md) setMinutesMd(msg.meeting.minutes.raw_md)
        if (msg.meeting.minutes) {
          setMinutesDetails(msg.meeting.minutes)
          if (msg.meeting.minutes.stale === true) setMinutesStale(true)
        }
        if (!referenceDirtyRef.current && typeof msg.meeting.reference_notes === "string") {
          setReferenceNotes(msg.meeting.reference_notes)
          setReferenceName(msg.meeting.reference_name || "")
        }
        if (!savingTranscriptRef.current && !generatingRef.current) setBusy(false)
      }
      if (msg.type === "meeting.imported" && msg.meeting) {
        setMeetingId(msg.meeting.id)
        setTitle(msg.meeting.title || titleRef.current)
        setStatus(msg.meeting.status || "ready")
        if (Array.isArray(msg.meeting.transcript)) {
          const formatted = formatLinesFromMeeting(msg.meeting.transcript)
          setTranscript(formatted)
          transcriptRef.current = formatted
          transcriptDirtyRef.current = false
        }
        linePcmRef.current = []
        setBusy(false)
        setImportStatus("已导入转写文件")
      }
      if (msg.type === "meeting.diarized" && msg.meeting) {
        setMeetingId(msg.meeting.id)
        setStatus(msg.meeting.status || "ready")
        if (Array.isArray(msg.meeting.transcript)) {
          const formatted = formatLinesFromMeeting(msg.meeting.transcript)
          setTranscript(formatted)
          transcriptRef.current = formatted
          transcriptDirtyRef.current = false
        }
        setBusy(false)
        const method = msg.diarize?.method || msg.meeting.diarize?.method
        const kRaw = msg.diarize?.k ?? msg.meeting.diarize?.k
        const k = typeof kRaw === "number" && Number.isFinite(kRaw) ? Math.floor(kRaw) : null
        setImportStatus(formatMeetingDiarizeStatus(method, k))
        if (k != null && k >= 2 && k <= 6) setDiarizeK(k)
      }
      if (msg.type === "meeting.minutes_result") {
        const request = minutesRequestRef.current
        if (!request || msg.id !== request.id) return
        if (msg.minutes?.raw_md) { setMinutesMd(msg.minutes.raw_md); setView("minutes") }
        setMinutesDetails(msg.minutes || null)
        setMinutesStale(msg.minutes?.stale === true || request.text !== transcriptRef.current || request.notes !== referenceNotesRef.current ||
          request.template !== templateMdRef.current || request.includeVisual !== includeVisualRef.current)
        if (msg.meeting?.id) {
          setMeetingId(msg.meeting.id)
          setStatus(msg.meeting.status || "done")
        }
        setBusy(false)
        setPendingGenerate(false)
        generatingRef.current = false
        minutesRequestRef.current = null
        setError(null)
      }
      if (msg.type === "meeting.error") {
        if (closePendingRef.current) closeFailureRef.current = true
        setError(knowledgeExportActiveRef.current && typeof msg.code === "string"
          ? knowledgeExportErrorText(msg.code, msg.message || "")
          : meetingRuntimeErrorText(msg))
        setBusy(false)
        setPendingGenerate(false)
        generatingRef.current = false
        if (msg.id === minutesRequestRef.current?.id) minutesRequestRef.current = null
        if (
          msg.code === "need_privacy_ack" ||
          msg.code === "already_recording" ||
          phaseRef.current === "starting"
        ) {
          setPhase("idle")
          destroyAdapter()
          dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })
          captureFinishedRef.current?.(false)
          captureFinishedRef.current = null
        }
      }
    },
    [destroyAdapter, dispatch, setPhase, finalizeCapture],
  )

  useMeetingMessages(onMsg)

  const ensureAck = () => {
    if (ack) return true
    setError("请先确认会议隐私说明（生成纪要会将转写文本发给已配置的 LLM）")
    return false
  }

  const acceptAck = () => {
    setAck(true)
    try {
      chrome.storage.local.set({ meeting_privacy_ack_v1: true })
    } catch {
      /* */
    }
    setError(null)
  }

  const createMeeting = () => {
    if (capturing || busy) return
    if (meetingIdRef.current && (minutesDirty || transcriptDirtyRef.current || referenceDirtyRef.current)) {
      setError("请先保存当前会议的修改，再新建会议。"); return
    }
    const previousId = meetingIdRef.current, epoch = recordingEpochRef.current
    setBusy(true); setError(null)
    void persistenceRef.current.create({ title: previousId ? undefined : title || undefined, thread_id: state.activeThreadId || undefined }).then(created => {
      if (!mountedRef.current || meetingIdRef.current !== previousId || recordingEpochRef.current !== epoch || phaseRef.current !== "idle") return
      if (previousId) { applySavedMeeting(created); return }
      setMeetingId(created.id); meetingIdRef.current = created.id
      setTitle(created.title || ""); setStatus(created.status || "draft")
      setTurns(created.original_transcript || [])
      setCaptureSourceLabel(meetingSourceRangeLabel(created.capture_summary))
    }).catch(() => { if (mountedRef.current) setError("新会议创建未确认；未开始录制，请重试") })
      .finally(() => { if (mountedRef.current) setBusy(false) })
  }

  const startLiveCapture = async (confirmed = false) => {
    const canStart = phaseRef.current === "idle"
    if (setup?.liveBlocker) { setError(setup.liveBlocker); return }
    if (!ensureAck()) return
    if (!props.purpose && !meetingId) {
      setError("请先新建会议会话")
      return
    }
    if (!companionConnected) {
      setError("桌面端未连接")
      return
    }
    if (state.dictationCaptureActive) {
      setError("听写进行中，请先结束听写再开始会议录音（全局同时仅一路本机 STT）")
      return
    }
    if (!canStart) return
    try { assistant.current?.beforeStart() } catch (cause) { setError((cause as Error).message); return }
    setView("transcript"); setReadingOriginal(true)
    if (!desktopInput && !localMedia.ok) {
      setError("当前环境无法访问麦克风")
      return
    }
    if (externalLive && liveTarget) {
      if (liveTarget.desktop_remote && (!desktopStream || desktopInput)) {
        setError("请在桌面会议页选择实时外部转写，在侧栏选择仅麦克风。")
        return
      }
      if (!liveTarget.ready) { setError(meetingAsrError("external_unconfigured")); return }
      if (!confirmed) {
        setPendingTarget({ identity: liveTarget.configIdentity, meetingId, thread: state.activeThreadId, audioScope })
        return
      }
      if (pendingTarget?.identity !== liveTarget.configIdentity || pendingTarget.meetingId !== meetingId ||
          pendingTarget.thread !== state.activeThreadId || pendingTarget.audioScope !== audioScope) return
    } else {
      if (!state.voicePrivacyAckV2) {
        setError("请先确认下方「本机语音隐私说明」（或：设置 → 输入与语音 → 启用本机转写）")
        return
      }
      if (!liveModelReady || !localBinaryReady) {
        setError("本机转写模型或二进制未就绪。请到设置 → 输入与语音 下载模型。")
        try {
          chrome.runtime.sendMessage({ type: "voice.model.get_state" })
        } catch {
          /* */
        }
        return
      }
      if (!localEngineReady) {
        setError("模型已就绪，但本机引擎尚未启用；请点击「启用本机转写」")
        return
      }
    }
    setPendingTarget(null); setCaptureBusy(false)
    setChooseDesktop(null); setMicrophoneFallback(null); fallbackDeclinedRef.current = false
    setDesktopMessage(""); updateDesktopSurface(null)
    setError(null)
    if (minutesMd) setMinutesStale(true)
    setLiveCorrections([])
    recordingEpochRef.current += 1
    startupContext.current = contextKey
    setPhase("starting")
    setSoftCapHint(false)
    wantGenerateRef.current = false
    finalizedRef.current = false
    closeFailureRef.current = false
    needsClosePersistenceRef.current = true
    closeMeetingIdRef.current = meetingId
    closeNeedsEndRef.current = true
    liveTextRef.current = []
    cancelStartingRef.current = false

    setContinuousStatus(null)
    let id = meetingId
    if (!id) {
      try {
        const created = await persistenceRef.current.create({ title: title || undefined, thread_id: state.activeThreadId || undefined })
        if (!mountedRef.current || phaseRef.current !== "starting" || cancelStartingRef.current || currentContext.current !== contextKey) return
        id = created.id
        meetingIdRef.current = id; setMeetingId(id); setTitle(created.title || title)
      } catch {
        setError("创建会议失败，请重试"); setPhase("idle"); return
      }
    }
    if (id) startContinuousCapture(id, defaultSpeakerRef.current.trim().slice(0, 32), externalLive ? liveTarget!.configIdentity : "local")
  }

  const stopLiveCapture = (andGenerate: boolean) => {
    const click = meetingStopClickAction(phaseRef.current)
    if (click === "ignore") return
    if (click === "still-stopping") {
      setError("仍在结束")
      try { adapterRef.current?.abort() } catch { /* */ }
      try { continuousRef.current?.actor.abort() } catch { /* */ }
      return
    }
    setPhase("stopping")
    wantGenerateRef.current = andGenerate
    const a = adapterRef.current
    if (!a) {
      finalizeCapture({ generate: andGenerate, id: meetingId })
      return
    }
    try {
      a.stop()
    } catch {
      finalizeCapture({ generate: andGenerate, id: meetingId })
    }
  }

  requestCloseRef.current = () => {
    if (minutesDirty) {
      setView("minutes"); setError("请先保存或取消纪要编辑，再收起面板。"); return Promise.resolve(false)
    }
    if (closePendingRef.current) return closePendingRef.current
    const leaveDraft = leaveDraftOnce.current
    leaveDraftOnce.current = false
    setCloseDraft("")
    const pending = Promise.resolve().then(async () => {
      setClosing(true)
      closeFailureRef.current = false
      try {
        if (saveFinishedRef.current && !await saveFinishedRef.current) {
          throw new Error("转写保存未确认，草稿仍保留。请重试保存后再收起")
        }
        if (importDoneRef.current) {
          importAbortRef.current = true
          if (externalImportActiveRef.current) importControllerRef.current?.abort()
          setImportStatus("正在中止导入并保存当前段…")
          const done = importDoneRef.current
          const finished = await new Promise<boolean>(resolve => {
            const timer = setTimeout(() => resolve(false), MEETING_STOP_FAILSAFE_MS)
            void done.then(ok => { clearTimeout(timer); resolve(ok) })
          })
          if (!finished) throw new Error(Boolean(importDoneRef.current)
            ? "导入仍在处理，已保留面板。请等待当前段完成，或中止导入后保存转写再收起"
            : "导入未完整保存，现有转写已保留。请点击“保存转写”后重试收起")
        }
        if (phaseRef.current !== "idle" || finalizingRef.current) {
          const finished = new Promise<boolean>(resolve => { captureFinishedRef.current = resolve })
          if (phaseRef.current === "starting" && !adapterRef.current) {
            // Wait for a pending legacy receipt without opening the microphone.
            cancelStartingRef.current = true
            setPhase("stopping")
          } else {
            stopLiveCapture(false)
          }
          if (!await finished) throw new Error("最后一段未完整处理，已保留面板和现有转写。请检查提示后重试收起")
        }
        if (needsClosePersistenceRef.current) {
          const id = closeMeetingIdRef.current
          if (!id) throw new Error("会议尚未创建完成，请稍后重试收起")
          await confirmMeetingClose({
            id,
            endRecording: closeNeedsEndRef.current,
            persistence: persistenceRef.current,
          })
          needsClosePersistenceRef.current = false
        }
        if (leaveDraft) return true
        if (transcriptDirtyRef.current && (setup || props.purpose)) {
          setView("transcript")
          setReadingOriginal(false)
          setCloseDraft("转写编辑稿尚未保存。请先保存转写，或返回继续编辑。")
          return false
        }
        if (referenceDirtyRef.current) {
          if (setup && !setup.editReady) {
            setCloseDraft(setup.done ? "参考笔记尚未保存。请先在桌面允许校订本次转写并保存笔记。" :
              "参考笔记尚未保存。完成转写后可在桌面允许保存本场笔记。")
            return false
          }
          let owner = meetingIdRef.current
          if (!owner) {
            const created = await persistenceRef.current.create({ title: titleRef.current || undefined })
            owner = created.id
            setMeetingId(owner)
          }
          const notes = referenceNotesRef.current, name = referenceNameRef.current
          await persistenceRef.current.request(owner!, "meeting.set_reference", "meeting.updated", {
            reference_notes: notes, reference_name: name,
          })
          if (notes !== referenceNotesRef.current || name !== referenceNameRef.current) {
            setCloseDraft("参考笔记又有修改，请核对后重新收起。")
            return false
          }
          referenceDirtyRef.current = false
          setReferenceStatus("参考笔记已保存")
        }
        return true
      } catch (cause) {
        setError(cause instanceof Error ? cause.message : "保存失败，已保留面板，请重试")
        return false
      } finally {
        setClosing(false)
        closePendingRef.current = null
      }
    })
    closePendingRef.current = pending
    return pending
  }

  useEffect(() => props.registerBeforeClose?.(() => requestCloseRef.current()), [props.registerBeforeClose])

  const ensureMeetingIdThen = (then: (id: string) => void, onFailure?: () => void) => {
    if (meetingId) {
      then(meetingId)
      return
    }
    // Create then wait for meeting.created — fire create and use one-shot listener
    const timer = setTimeout(() => {
      chrome.runtime.onMessage.removeListener(listener)
      onFailure?.()
    }, 8000)
    const listener = (msg: any) => {
      if (msg?.type === "meeting.created" && msg.meeting?.id) {
        chrome.runtime.onMessage.removeListener(listener)
        clearTimeout(timer)
        setMeetingId(msg.meeting.id)
        then(msg.meeting.id)
      }
      return false
    }
    chrome.runtime.onMessage.addListener(listener)
    sendViaRuntime({
      type: "meeting.create",
      v: 1,
      title: title || undefined,
      thread_id: state.activeThreadId || undefined,
    })
  }

  // Request ids correlate receipts. Only a separately acknowledged meeting
  // id can own the edit. Keep any newer text typed while waiting.
  const editTranscript = async (kind: "meeting.apply_silence_cut" | "meeting.bulk_speaker" | "meeting.import_text", file?: File) => {
    if (!ensureAck() || busy || capturing) return
    if (!companionConnected) { setError("请先连接桌面版，原文仍保留在编辑框中"); return }
    const speaker = defaultSpeaker.trim().slice(0, 32)
    if (kind === "meeting.bulk_speaker" && !speaker) { setError("请先填写默认说话人标签（如「我」）"); return }
    const before = transcriptRef.current
    let owner = meetingIdRef.current
    if (!owner && !before.trim() && !file) { setError("请先输入或导入转写"); return }
    const epoch = recordingEpochRef.current
    const current = () => mountedRef.current && meetingIdRef.current === owner && recordingEpochRef.current === epoch && phaseRef.current === "idle"
    setBusy(true)
    setError(null)
    setImportStatus(file ? `读取 ${file.name}…` : null)
    try {
      const text = file ? await readMeetingText(file) : before.trim() || undefined
      if (!current()) return
      if (transcriptRef.current !== before) throw new Error("编辑稿已变化，请核对后重试")
      const rpc = persistenceRef.current
      if (!owner) {
        const created = await rpc.create({
          title: title || file?.name.replace(/\.[^.]+$/, ""),
          thread_id: state.activeThreadId || undefined,
        })
        if (!current()) return
        owner = created.id
        meetingIdRef.current = owner
        setMeetingId(owner)
        setTitle(created.title || "")
      }
      if (!owner) throw new Error("未收到新会议的保存回执")
      await rpc.waitForWrites(owner)
      if (!current()) return
      if (transcriptRef.current !== before || !companionConnectedRef.current) throw new Error("编辑稿或连接已变化，请核对后重试")
      const saved = await rpc.request(owner, kind, file ? "meeting.imported" : "meeting.updated", {
        text, ...(file ? { privacy_ack_v1: true } : kind === "meeting.bulk_speaker" ? { speaker } : {}),
      })
      if (!current()) return
      if (transcriptRef.current !== before) throw new Error("已保存先前版本，编辑框保留了后续输入")
      const formatted = formatLinesFromMeeting(saved.transcript)
      if (!formatted.trim()) throw new Error("未收到完整转写，请核对后重试")
      setStatus(saved.status || "ready")
      setTranscript(formatted)
      transcriptRef.current = formatted
      transcriptDirtyRef.current = false
      if (saved.minutes?.stale) setMinutesStale(true)
      if (file) linePcmRef.current = []
      setImportStatus(file ? "已导入转写文件" : kind === "meeting.bulk_speaker" ? `已将全部行标为「${speaker}」` : "已完成智能分段")
    } catch (cause) {
      if (current()) {
        setImportStatus(null)
        setError(cause instanceof Error ? cause.message : "未能确认转写已保存，请核对后重试")
      }
    } finally {
      if (mountedRef.current && recordingEpochRef.current === epoch) setBusy(false)
    }
  }
  const applySilenceCut = () => void editTranscript("meeting.apply_silence_cut")
  const bulkLabelSpeaker = () => void editTranscript("meeting.bulk_speaker")
  const onImportTextFile = (file: File | null) => file && editTranscript("meeting.import_text", file)

  const onImportReferenceFile = async (file: File | null) => {
    if (!file || busy || capturing) return
    if (!companionConnected) { setError("桌面端未连接，参考笔记仍可手动输入"); return }
    if (!/\.(txt|md|docx)$/i.test(file.name)) { setError("参考笔记仅支持 .txt、.md、.docx"); return }
    // Base64 plus JSON must remain below Companion's 10 MiB WS frame cap.
    if (file.size > 7 * 1024 * 1024) { setError("参考文件超过 7 MB，请精简后导入"); return }
    const requestId = `meeting-reference-${crypto.randomUUID()}`
    referenceImportRef.current = requestId
    setBusy(true)
    setError(null)
    setReferenceStatus(`正在读取 ${file.name}…`)
    try {
      const content = uint8ToBase64(new Uint8Array(await file.arrayBuffer()))
      const reference = await new Promise<{ name: string; text: string }>((resolve, reject) => {
        let finished = false
        const finish = (error?: Error, value?: { name: string; text: string }) => {
          if (finished) return
          finished = true
          clearTimeout(timer)
          chrome.runtime.onMessage.removeListener(listener)
          error ? reject(error) : resolve(value!)
        }
        const listener = (message: any) => {
          if (message.id !== requestId) return
          if (message.type === "meeting.reference_imported" && typeof message.reference?.text === "string") {
            finish(undefined, message.reference)
          } else if (message.type === "meeting.error" || message.type === "error") {
            finish(new Error(message.message || message.error || "参考文件解析失败"))
          }
        }
        const timer = setTimeout(() => finish(new Error("参考文件解析超时，原笔记仍保留")), 30_000)
        chrome.runtime.onMessage.addListener(listener)
        try {
          chrome.runtime.sendMessage({ type: "meeting.import_reference", v: 1, id: requestId,
            file: { name: file.name, type: file.type, content } }, reply => {
            if (chrome.runtime.lastError || reply?.ok === false || reply?.sent === false) finish(new Error("参考文件未发送，请检查桌面端连接"))
          })
        } catch { finish(new Error("参考文件未发送，请检查桌面端连接")) }
      })
      if (!mountedRef.current || referenceImportRef.current !== requestId) return
      setReferenceNotes(reference.text)
      setReferenceName(reference.name)
      referenceNotesRef.current = reference.text
      referenceNameRef.current = reference.name
      referenceDirtyRef.current = true
      setReferenceStatus(`已导入 ${reference.name} · ${reference.text.length} 字；生成前会保存`)
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : "参考文件导入失败，原笔记仍保留")
      setReferenceStatus("导入失败，原笔记仍保留")
    } finally {
      referenceImportRef.current = null
      setBusy(false)
    }
  }

  const onImportAudioFile = async (file: File | null) => {
    if (!file || importDoneRef.current) return
    if (setup?.fileBlocker) { setError(setup.fileBlocker); return }
    if (!ensureAck()) return
    if (!companionConnected) {
      setError("桌面端未连接")
      return
    }
    if (state.dictationCaptureActive || capturing) {
      setError("听写或会议录音进行中，请先结束后再导入音频")
      return
    }
    setError(null)
    setBusy(true)
    importAbortRef.current = false
    const controller = new AbortController()
    importControllerRef.current = controller
    const previousText = transcriptRef.current
    const hasPreviousText = previousText.trim().length > 0
    dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: true })
    setImportStatus("读取会议转写设置…")
    let resolveImport!: (ok: boolean) => void
    let importSucceeded = true
    importDoneRef.current = new Promise<boolean>(resolve => { resolveImport = resolve })
    let channel: ReturnType<typeof createMeetingRuntimeChannel> | undefined
    let externalJob: Extract<Awaited<ReturnType<typeof beginMeetingExternalImport>>, { ok: true }> | undefined
    let desktopFile = false
    let desktopRemote = false

    try {
      channel = createMeetingRuntimeChannel(() => {}, () => {
        if (desktopFile || desktopRemote) {
          importAbortRef.current = true
          controller.abort()
        }
      })
      let target
      try { target = meetingAsrState(await channel.request({ type: "meeting.asr.get" })) } catch { /* report below */ }
      if (importAbortRef.current) {
        setImportStatus("已取消导入，音频未发送。")
        return
      }
      if (!target) {
        setError("无法核对会议转写设置。请检查桌面端连接和版本。")
        setImportStatus("音频未发送。")
        return
      }
      const external = target.mode === "external"
      desktopRemote = external && target.desktop_remote === true
      if (desktopRemote && target.desktop_live) {
        setError("实时转写不包含文件导入。请结束当前授权，单独允许一次文件转写。")
        setImportStatus("音频未发送。")
        return
      }
      desktopFile = !external && target.desktop_file === true
      const nonce = target.desktop_file_nonce
      if (desktopFile && (!target.ready || target.model !== activeModelId || typeof nonce !== "string" || !/^[a-f0-9-]{36}$/.test(nonce))) {
        setError("请先在桌面会议页选择 Whisper 模型并点击「允许转写一份音频文件」")
        setImportStatus("音频未发送。")
        return
      }
      if ((desktopFile || desktopRemote) && hasPreviousText) {
        setError("请先保存当前转写并打开空白会议，再导入音频文件。")
        setImportStatus("音频未发送。")
        return
      }
      externalImportActiveRef.current = external
      if (external && !target.ready) {
        setError(desktopRemote ? "请先在桌面会议页核对外部地址并允许一次文件转写。" : meetingAsrError("external_unconfigured"))
        setImportStatus("音频未发送。")
        return
      }
      if (!external && !state.voicePrivacyAckV2) {
        setError("请先确认下方「本机语音隐私说明」，再使用本机转写。")
        setImportStatus(null)
        return
      }
      if (!external && (!localModelReady || !localBinaryReady)) {
        setError("本机转写模型或二进制未就绪")
        setImportStatus(null)
        return
      }

      setImportStatus("解码音频…")
      const decoded = await fileToWavSegments(file, external ? {
        segmentMs: target.segmentMs, keepShortTail: true, encodeOnDemand: true,
      } : desktopFile ? { encodeOnDemand: true } : undefined)
      if (importAbortRef.current) {
        setImportStatus("已取消导入，音频未发送。")
        return
      }
      if (decoded.ok === false) {
        importSucceeded = false
        setError(decoded.message)
        setBusy(false)
        setImportStatus(null)
        dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })
        return
      }

      if (external) {
        setImportStatus(null)
        const copy = meetingExternalConfirmation(file.name, target, decoded.durationSec, decoded.segments.length)
        const approved = await new Promise<boolean>(resolve => {
          const finish = (approved: boolean) => {
            controller.signal.removeEventListener("abort", cancel)
            setImportApproval(null)
            resolve(approved && !controller.signal.aborted)
          }
          const cancel = () => finish(false)
          if (controller.signal.aborted) cancel()
          else {
            controller.signal.addEventListener("abort", cancel, { once: true })
            setImportApproval({ copy, finish })
          }
        })
        if (!approved) {
          setImportStatus("已取消外部转写，音频未发送。")
          return
        }
      }

      let id = meetingId
      if ((desktopFile || desktopRemote) && (!mountedRef.current || meetingIdRef.current !== id || transcriptRef.current !== previousText)) {
        setError("会议或编辑内容已变化，请重新选择音频。")
        setImportStatus("音频未发送。")
        return
      }
      if (!id) {
        const created = await persistenceRef.current.create({
          title: title || file.name.replace(/\.[^.]+$/, ""),
          thread_id: state.activeThreadId || undefined,
        })
        id = created.id
        if (desktopFile || desktopRemote) meetingIdRef.current = created.id
        setMeetingId(id)
      }
      if (!id) {
        importSucceeded = false
        setError("无法创建会议会话")
        setBusy(false)
        setImportStatus(null)
        dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })
        return
      }
      if (importAbortRef.current) {
        setImportStatus("已取消导入，音频未发送。")
        return
      }
      if (external) {
        setImportStatus("核对本次发送的音频段…")
        const job = await beginMeetingExternalImport({
          desktop: desktopRemote,
          request: channel.request, configIdentity: target.configIdentity, segments: decoded.segments, lang: liveLang,
          requestTimeoutMs: target.requestTimeoutMs, signal: controller.signal,
        })
        if (job.ok === false) {
          if (job.code !== "aborted") setError(meetingAsrError(job.code))
          setImportStatus(job.code === "aborted" ? "已取消外部转写，音频未发送。" : "未开始外部转写，音频未发送。")
          return
        }
        externalJob = job
      }
      closeMeetingIdRef.current = id
      closeNeedsEndRef.current = false
      needsClosePersistenceRef.current = true
      liveTextRef.current = []

      const total = decoded.segments.length
      const totalFrames = Math.round(decoded.segments[total - 1]!.t1Sec * 16_000)
      if (desktopFile) {
        const bound = await persistenceRef.current.request(id, "meeting.get", "meeting.get_result")
        if (bound.desktop_file_nonce !== nonce || !mountedRef.current || controller.signal.aborted ||
            meetingIdRef.current !== id || transcriptRef.current !== previousText || bound.transcript.length) {
          setError("文件转写授权或会议已变化，请重新选择文件。")
          setImportStatus("音频未发送。")
          return
        }
      }
      let failedAt: number | null = null
      let done = 0
      const pcms: Uint8Array[] = []
      const texts: string[] = []
      const sourceLabel = external ? "外部转写" : "本机转写"
      setImportStatus(`${sourceLabel} 0/${total} 段…`)
      let externalFailure: string | undefined
      for (let i = 0; i < total; i++) {
        if (importAbortRef.current) break
        const seg = decoded.segments[i]!
        setImportStatus(`${sourceLabel} ${i + 1}/${total} 段…`)
        const sid = desktopFile ? `mtg-imp-native-${id}-${i}-${nonce}` : `mtg-imp-${id}-${i}-${Date.now().toString(36)}`
        const r: { ok: true; text: string } | { ok: false; code: string; delivery?: MeetingAsrDelivery } = externalJob
          ? await externalJob.transcribe(seg) : await transcribeWavViaStt({
          wav: seg.wav,
          sessionId: sid,
          lang: liveLang,
          modelId: activeModelId,
          desktop: desktopFile ? { totalFrames, endFrame: Math.round(seg.t1Sec * 16_000) } : undefined,
          send: desktopFile ? message => {
            chrome.runtime.sendMessage(message, reply => {
              if (chrome.runtime.lastError || reply?.ok !== true) controller.abort()
            })
          } : sendViaRuntime,
          onMessage: subscribeVoiceStt,
          signal: controller.signal,
        })
        if (r.ok === false) {
          importSucceeded = importAbortRef.current
          failedAt = i + 1
          if (r.delivery) {
            externalFailure = `第 ${failedAt} 段。\n${meetingAsrError(r.code)}${meetingAsrDelivery(r.delivery)}`
          } else if (!importAbortRef.current) setError(r.code === "meeting_asr_configuration_changed"
            ? "会议转写方式已变化，请重新选择录音。"
            : `音频第 ${i + 1} 段转写失败：${r.code}`)
          break
        }
        if (r.text.trim()) {
          // One physical line per segment so PCM stays aligned (dual-review nit)
          const oneLine = r.text.trim().replace(/\s*\n+\s*/g, " ")
          texts.push(oneLine)
          if (!desktopFile && !desktopRemote && !hasPreviousText) pcms.push(wavToRawPcm(seg.wav))
          // local preview (speaker optional)
          if (!desktopFile) appendLocalAndRemote(oneLine, id)
        }
        done = i + 1
      }
      linePcmRef.current = hasPreviousText ? [] : pcms
      if (desktopFile) {
        // Rust has already acknowledged journalled originals. Never submit
        // them again as pasted edits or publish an interrupted recording.
        if (done !== total || controller.signal.aborted) {
          importSucceeded = false
          setImportStatus(`文件转写中断（已确认 ${done}/${total} 段），可在桌面档案中核对已保存的文字。`)
          return
        }
        const saved = await persistenceRef.current.request(id, "meeting.get", "meeting.get_result")
        if (!mountedRef.current || meetingIdRef.current !== id || controller.signal.aborted) return
        if (saved.transcript.length !== texts.length || !saved.ended_at ||
            !texts.every((text, i) => saved.transcript[i]?.text === text)) throw new Error("未核对到完整的文件转写")
        if (transcriptRef.current !== previousText) {
          setImportStatus("文件已转写，请在桌面打开原稿。编辑框保留了后续输入。")
          return
        }
        const formatted = formatLinesFromMeeting(saved.transcript)
        setTranscript(formatted)
        transcriptRef.current = formatted
        transcriptDirtyRef.current = false
        setTurns(saved.original_transcript || [])
        setStatus(saved.status)
        // The preparation card tracks grants as they change. Keep the
        // receipt about the file itself so it cannot contradict a later grant.
        setImportStatus(formatted ? "已在桌面保存转写原稿，未保留音频。" : "音频中没有识别到可用语音，未生成空白档案。")
        return
      }

      // Single set_transcript so line count == features (avoid append race before diarize)
      if (texts.length > 0 && id) {
        const sp = defaultSpeakerRef.current.trim().slice(0, 32)
        const importedText = texts.map(text => sp ? `${sp}: ${text}` : text).join("\n\n")
        const body = previousText ? `${previousText}\n\n${importedText}` : importedText
        setTranscript(body)
        transcriptRef.current = body
        await persistenceRef.current.waitForWrites(id)
        const saved = await persistenceRef.current.write(id, "meeting.set_transcript", {
          text: body,
          source: "user_edit",
          silence_cut: false,
        })
        if (!saved) {
          importSucceeded = false
          setError("录音转写尚未确认保存；完整原文仍保留，请点击「保存转写」重试")
          setImportStatus("转写已追加到编辑稿，尚未确认保存")
          return
        }
        // Restore default-speaker when not auto-diarizing (Mtg2 contract)
        if (sp && !hasPreviousText && !autoDiarizeAfterImport) {
          await persistenceRef.current.request(id, "meeting.bulk_speaker", "meeting.updated", { speaker: sp })
        }
      }

      setBusy(false)
      if (importAbortRef.current) {
        setImportStatus(`导入已中止（已完成 ${done}/${total} 段）${externalFailure ? `。${externalFailure}` : ""}`)
      } else if (failedAt != null) {
        setImportStatus(`导入未完成（已完成 ${done}/${total} 段）${externalFailure ? `。${externalFailure}` : `，失败于第 ${failedAt} 段`}`)
      } else {
        setImportStatus(`音频导入完成 ${done}/${total} 段`)
        if (autoDiarizeAfterImport && !hasPreviousText && pcms.length >= 2 && id) {
          // embedding 引擎；模型未就绪 → 显式引导下载（#260 硬约束，不静默落回）
          if (!diarizeModelReady) {
            setError(mapMeetingDiarizeError("embedding_model_required"))
          } else {
            setBusy(true)
            await runUploadDiarize(id, pcms, "embedding")
          }
        }
        if (hasPreviousText) setImportStatus(`已追加 ${done}/${total} 段；已有文字保留，合并稿不能自动按音频标说话人`)
      }
      dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })
    } catch (cause) {
      importSucceeded = false
      if (desktopFile) {
        setError(cause instanceof Error ? cause.message : "转写未完成")
        setImportStatus("请在桌面核对已保存的文字。原音频文件未改变。")
        return
      }
      setError(cause instanceof Error ? `${cause.message}；已识别文字仍在，请点击「保存转写」后重试` : "音频导入失败，已保留现有转写；请点击「保存转写」后重试")
      setImportStatus("导入未完成，已识别文字保留在编辑稿中")
    } finally {
      externalJob?.dispose()
      channel?.destroy()
      setBusy(false)
      dispatch({ type: "SET_MEETING_CAPTURE_ACTIVE", active: false })
      importDoneRef.current = null
      importControllerRef.current = null
      externalImportActiveRef.current = false
      resolveImport(importSucceeded)
    }
  }

  /**
   * #260 PCM 上传自动标说话人：embedding = companion ONNX 说话人嵌入聚类；
   * audio_cluster = 旧版 3 维声学特征显式回退（区分度低 · 无需模型）。
   * 成功态由 meeting.diarized 运行时处理器收尾（busy/importStatus）。
   */
  const runUploadDiarize = async (
    id: string,
    pcmSegments: Uint8Array[],
    mode: "embedding" | "audio_cluster",
  ): Promise<boolean> => {
    if (mode === "embedding" && !diarizeModelReady) {
      setError(mapMeetingDiarizeError("embedding_model_required"))
      setBusy(false)
      return false
    }
    setBusy(true)
    setError(null)
    const label = mode === "embedding" ? "说话人嵌入" : "旧版 3 维特征"
    setImportStatus(`${label} 0/${pcmSegments.length} 段…`)
    const r = await diarizeViaEmbeddingUpload({
      meetingId: id,
      pcmSegments,
      k: diarizeK,
      mode,
      send: sendViaRuntime,
      onMessage: subscribeMeetingRuntime,
      onProgress: (p) => setImportStatus(`${label} ${p.done}/${p.total} 段…`),
    })
    if (r.ok === false) {
      setError(mapMeetingDiarizeError(r.code, r.message))
      setBusy(false)
      setImportStatus(null)
      return false
    }
    return true
  }

  const nativeGrouping = liveTarget?.desktop_file === true || liveTarget?.desktop_remote === true
  const groupDesktopSpeech = async () => {
    const id = meetingIdRef.current
    if (!id || !nativeGrouping || !ensureAck() || capturing || busy) return
    if (externalLive || (diarizeK !== 0 && (diarizeK < 2 || diarizeK > 6))) { setError("请使用本机转写，选择自动或 2 到 6 个声音分组"); return }
    const previous = transcriptRef.current
    const epoch = recordingEpochRef.current
    const current = () => mountedRef.current && meetingIdRef.current === id && recordingEpochRef.current === epoch
    setBusy(true)
    setImportStatus("正在核对分组授权和原稿…")
    setError(null)
    try {
      const rpc = persistenceRef.current
      await rpc.waitForWrites(id)
      const saved = await rpc.request(id, "meeting.get", "meeting.get_result")
      if (!current()) return
      const scope = saved.desktop_acoustic
      if (!scope?.token || !Number.isSafeInteger(scope.usable)) throw new Error("请在开始转写前，在桌面允许本次声学分组。仅限本次完整原稿。")
      if (scope.failed === true) throw new Error("有片段未取得 3D-Speaker 特征。请核对权重和音频，原稿已保留。")
      const method = scope.method === "embedding" ? "embedding" : "audio_cluster"
      if (scope.method !== undefined && method !== scope.method) throw new Error("分组方法已变化，请重新授权。")
      if (method === "embedding" && scope.usable < Math.max(2,diarizeK)) throw new Error("未署名片段不足，请减少分组数量。")
      if (method === "audio_cluster" && scope.usable < 2 * Math.max(2,diarizeK)) throw new Error(`可用的未署名语音仅 ${scope.usable} 段。每组至少需要两段，请减少分组数或手动标注。`)
      const normalized = (s: string) => s.split(/\r?\n/).map(line => line.trim()).filter(Boolean).join("\n")
      if (previous !== transcriptRef.current || normalized(previous) !== normalized(formatLinesFromMeeting(saved.transcript))) {
        throw new Error("编辑稿与原稿不同，已保留现有文字。请在桌面校阅原稿。")
      }
      const updated = await rpc.request(id, "meeting.auto_diarize", "meeting.diarized", {
        mode: method, k: diarizeK, preserve_manual: true, privacy_ack_v1: true, desktop_acoustic_token: scope.token,
      })
      if (!current()) return
      if (transcriptRef.current !== previous) throw new Error("已在桌面另存分组结果。编辑框保留后续输入。")
      const formatted = formatLinesFromMeeting(updated.transcript)
      const chosen = desktopGroupCount(updated.diarize, diarizeK, scope.usable, method)
      if (!formatted.trim() || chosen === null) throw new Error("无法核对分组结果，请在桌面查看")
      transcriptRef.current = formatted
      transcriptDirtyRef.current = false
      setTranscript(formatted)
      setReadingOriginal(false)
      if (updated.minutes?.stale) setMinutesStale(true)
      setImportStatus(`已按 ${method === "embedding" ? "3D-Speaker" : "声音特征"} 试分 ${chosen} 组，已有署名保留。请逐段复核，组号不代表真实身份。`)
      setSetupRevision(n => n + 1)
    } catch (cause) {
      if (current()) {
        setImportStatus(null)
        setError(cause instanceof Error ? cause.message : "本次声学分组未完成")
      }
    } finally {
      if (current()) setBusy(false)
    }
  }

  const runAutoDiarize = (mode: "embedding" | "audio_cluster" | "text_gap") => {
    if (!ensureAck()) return
    if (!meetingId && !transcript.trim()) {
      setError("请先创建会议或导入/录制转写")
      return
    }
    if (!transcript.trim()) {
      setError("转写为空，无法标说话人")
      return
    }
    if (mode === "embedding" || mode === "audio_cluster") {
      const pcms = linePcmRef.current
      if (!pcms.length) {
        setError("暂无音频段：请先「上传音频转写」以启用说话人分离（纯粘贴请用弱标）")
        return
      }
      // embedding 需模型；旧版 3 维是用户显式选择，不是模型缺失的静默落回
      if (mode === "embedding" && !diarizeModelReady) {
        setError(mapMeetingDiarizeError("embedding_model_required"))
        return
      }
      setBusy(true)
      setError(null)
      ensureMeetingIdThen((id) => {
        void runUploadDiarize(id, pcms, mode)
      })
      return
    }
    setBusy(true)
    setError(null)
    ensureMeetingIdThen((id) => {
      sendViaRuntime({
        type: "meeting.auto_diarize",
        v: 1,
        id,
        privacy_ack_v1: true,
        mode: "text_gap",
        k: diarizeK,
        text: transcriptRef.current.trim() || undefined,
      })
    })
  }

  const generate = () => {
    if (!ensureAck()) return
    if (capturing) {
      setError("请先结束录音再生成纪要，或使用「结束并生成纪要」")
      return
    }
    if (!transcript.trim() && !meetingId) {
      setError("请先粘贴转写文本或完成录音")
      return
    }
    setBusy(true)
    setError(null)
    sendMinutesJob(meetingId)
  }

  const saveTranscript = () => {
    if (busy || capturing || closing || savingTranscriptRef.current || !companionConnected || !transcript.trim()) return
    if (!ensureAck()) return
    const text = transcriptRef.current
    savingTranscriptRef.current = true
    let finishSave!: (ok: boolean) => void
    saveFinishedRef.current = new Promise<boolean>(resolve => { finishSave = resolve })
    setBusy(true)
    setError(null)
    setStatus("正在保存转写…")
    ensureMeetingIdThen(id => {
      if (closeMeetingIdRef.current !== id) closeNeedsEndRef.current = false
      closeMeetingIdRef.current = id
      needsClosePersistenceRef.current = true
      void persistenceRef.current.write(id, "meeting.set_transcript", { text, source: "user_edit", silence_cut: false }).then(ok => {
        savingTranscriptRef.current = false
        saveFinishedRef.current = null
        finishSave(ok)
        setBusy(false)
        if (ok) {
          const unchanged = transcriptRef.current === text
          if (unchanged) transcriptDirtyRef.current = false
          setStatus(unchanged ? "已保存转写" : "已保存；当前编辑仍需保存")
        } else setError("转写保存未确认，草稿仍保留。请检查连接后重试保存")
      })
    }, () => {
      savingTranscriptRef.current = false
      saveFinishedRef.current = null
      finishSave(false)
      setBusy(false)
      setError("创建会议超时，草稿仍保留。请重试保存")
    })
  }

  const copyMinutes = async () => {
    if (!minutesMd) return
    try {
      await navigator.clipboard.writeText(minutesMd)
      setStatus("已复制纪要")
    } catch {
      setError("复制失败")
    }
  }

  async function openListedMeeting(id: string) {
    if (phaseRef.current !== "idle" || taskBusy || minutesConfirmation || minutesDirty || transcriptDirtyRef.current || referenceDirtyRef.current) {
      setError("请先结束当前操作并保存修改，再打开另一份会议记录。")
      return
    }
    setLoadingMeeting(true)
    try {
      const saved = await persistenceRef.current.request(id, "meeting.get", "meeting.get_result")
      if (phaseRef.current !== "idle") return
      applySavedMeeting(saved)
      setConfirmDelete(false)
    } catch {
      setError("读取会议失败，请重新打开。")
    } finally {
      setLoadingMeeting(false)
    }
  }
  function forgetOpenMeeting() {
    meetingIdRef.current = null
    setMeetingId(null)
    setTitle("")
    setTranscript("")
    setTurns([])
    setMinutesMd("")
    setMinutesDetails(null)
    setReferenceNotes("")
    setReferenceName("")
    setStatus("")
    setEndedRetention(null)
    setConfirmDelete(false)
    setDesktopMessage("这场会议已删除。")
  }
  async function deleteOpenMeeting() {
    const id = meetingIdRef.current
    if (!id || capturing) return
    setBusy(true)
    try {
      await deleteWorkbenchMeeting(id)
      if (meetingIdRef.current === id) forgetOpenMeeting()
    } catch {
      setError("删除失败，请重试。会议和本机录屏都还在。")
    } finally {
      setBusy(false)
    }
  }

  const localReadyLabel = !companionConnected
    ? "桌面端未连接"
    : meetingOnDevice ? "macOS 系统语音 · 仅在设备端识别 · 当前系统语言"
    : !localModelReady || !localBinaryReady
      ? "本机 STT 未就绪"
      : !localEngineReady ? "本机模型已就绪，识别引擎未启用" : `本机 Whisper · ${activeModelId} · 按段转写`

  let startBlocker = ""
  if (!companionConnected) startBlocker = "请先连接桌面端"
  else if (!ack || (!externalLive && !state.voicePrivacyAckV2)) startBlocker = "请先确认下方的隐私说明"
  else if (setup?.file) startBlocker = setup.fileBlocker
  else if (setup?.liveBlocker) startBlocker = setup.liveBlocker
  else if (!props.purpose && !meetingId) startBlocker = "请先新建会议会话"
  else if (externalLive && liveTarget?.desktop_remote && !desktopStream) startBlocker = "请在桌面会议页单独允许一次实时外部转写。"
  else if (desktopStream && desktopInput) startBlocker = "本次外部转写仅支持麦克风。请切换采集来源。"
  else if (externalLive && !liveTarget?.ready) startBlocker = "请先配置会议转写服务"
  else if (!externalLive && (!localBinaryReady || !liveModelReady)) startBlocker = "请先安装本机组件与模型"
  else if (!externalLive && !localEngineReady) startBlocker = "请先启用本机转写"
  const hasCaptureControls = capturing || view === "transcript" || view === "materials"
  const showingDocument = !capturing && view === "minutes" && !!minutesMd
  // A saved minutes that still matches its materials needs no regeneration; the
  // button comes back only after the transcript, notes or template change.
  const minutesOptionsChanged = (templateHash !== undefined && templateHash !== (minutesDetails?.template_sha256 ?? null)) || includeVisualRef.current !== (minutesDetails?.include_visual !== false)
  const minutesCurrent = !!minutesMd && !minutesStale && !minutesDirty && !minutesConfirmation && !minutesOptionsChanged
  const generatedAt = minutesDetails?.generated_at
  const hasGeneratedDate = typeof generatedAt === "string" && Number.isFinite(Date.parse(generatedAt))

  const privacyNotice = <>
    {/* Live capture and local imports require voice_privacy_ack_v2.
        Previously only reachable via Settings → 启用本机转写 (easy to miss). */}
    {!externalLive && !state.voicePrivacyAckV2 && (
      <div
        data-testid="meeting-voice-privacy-v2"
        style={{
          border: `1px solid ${tokens.border}`,
          borderRadius: 8,
          padding: 10,
          fontSize: 11,
          lineHeight: 1.45,
          color: tokens.textSecondary,
        }}
      >
        <details open={props.purpose ? undefined : true}>
        <summary>本机语音隐私说明 · 麦克风音频由本机识别</summary>
        <ul style={{ margin: 0, paddingLeft: 18 }}>
          {VOICE_PRIVACY_ACK_V2_CLAUSES.map((c) => (
            <li key={c.slice(0, 24)}>{c}</li>
          ))}
        </ul>
        </details>
        <button
          type="button"
          data-testid="meeting-voice-privacy-v2-accept"
          onClick={() => {
            dispatch({ type: "SET_VOICE_PRIVACY_ACK_V2", ack: true })
            setError(null)
            // Companion refuses voice.stt.* unless sttEngine=local — flip if model ready.
            if (!props.purpose && !meetingOnDevice && localModelReady && localBinaryReady) {
              // Companion validate requires source:"settings" for set_engine (settings dual fence).
              sendViaRuntime({
                type: "voice.model.set_engine",
                engine: "local",
                privacy_ack_v2: true,
                source: "settings",
              })
            }
          }}
          style={{ ...btnStyle(true), marginTop: 8, padding: "4px 10px", fontSize: 12 }}
        >
          同意本机语音隐私说明
          {!props.purpose && localModelReady && localBinaryReady ? "并启用本机转写" : ""}
        </button>
        {!setup && (!liveModelReady || !localBinaryReady) ? (
          <div style={{ marginTop: 6, fontSize: 10, color: tokens.warning }}>
            模型或本机组件未就绪时：侧栏 ⋯ → 设置 → 输入与语音 → 下载组件/模型 → 启用本机转写。
          </div>
        ) : null}
      </div>
    )}

    <MeetingPrivacyGate
      acked={ack}
      onAck={acceptAck}
      detailsOpen={!props.purpose}
      buttonStyle={{ ...btnStyle(true), marginTop: 8, padding: "4px 10px", fontSize: 12 }}
    >
      <ul style={{ margin: 0, paddingLeft: 18 }}>
        <li>会创建本地会话产物（转写 ± 可选音频）。</li>
        <li>{retentionNotice}</li>
        <li>生成纪要将把转写文本发给你已配置的 LLM。</li>
        <li>默认设置下，会议录音在本机转写；不会自动开始录音。选用外部转写时，每次录制或导入前都需确认模型与音频接收地址。</li>
        <li>多方录音法律合规由你负责。</li>
      </ul>
      <p>桌面录制的视频及所选声音保存在本机会议目录。{nativeGrouping ? "本次授权期间可在「会议回放」播放，结束授权后可在桌面查看或归档。" : "打开这场会议的「会议回放」即可播放，删除会议时会一并清除。"}</p>
    </MeetingPrivacyGate>

  </>

  return (
    <div
      data-testid="meeting-panel"
      className={props.purpose ? "meeting-workspace cm-workbench-meeting" : "meeting-workspace"}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: 10,
        padding: props.purpose ? "clamp(10px, 2vw, 28px)" : 12,
        height: props.purpose ? "auto" : "100%",
        overflow: props.purpose ? "visible" : "auto",
        background: tokens.bg,
        color: tokens.text,
        fontSize: 13,
      }}
    >
      <style>{meetingReaderStyles}</style>
      {loadingMeeting && <p role="status">正在打开会议记录…</p>}
      <fieldset disabled={closing || loadingMeeting} style={{ display: "contents" }}>
      <header className={props.purpose ? "meeting-hero" : "meeting-sheet-heading"}>
        <div className="meeting-heading-text">
          {props.purpose ? <>
            <span className="meeting-context">{capturing ? "正在录制" : showingDocument ? "会议纪要" : props.purpose === "transcribe" ? "转写工作台" : "会议工作台"}</span>
            {title.trim() ? <h1>{title}</h1> : <h1>{props.purpose === "transcribe" ? "实时转写" : "会议记录"}</h1>}
            {showingDocument && <div className="meeting-meta">
              {hasGeneratedDate && <time dateTime={generatedAt}>生成于 {new Date(generatedAt).toLocaleString()}</time>}
              <span>{minutesDetails?.edited_at ? "已校订" : "AI 草稿"}</span>
            </div>}
          </> : <strong>会议记录</strong>}
        </div>
        <button
          type="button"
          onClick={() => {
            if (props.registerBeforeClose) props.onClose()
            else void requestCloseRef.current().then(allowed => { if (allowed) props.onClose() })
          }}
          title={capturing ? "结束录制并收起面板" : "收起会议"}
          aria-label={capturing ? "结束录制并收起面板" : "收起会议"}
          className="meeting-collapse"
        >
          {capturing ? "结束并收起" : "收起会议"}
        </button>
        {props.purpose === "meeting" && meetingId && !capturing && companionConnected && (nativeGrouping
          ? <span className="meeting-context">结束授权后可在桌面归档</span> : confirmDelete
          ? <>
            <button type="button" className="cm-p-link" disabled={busy} onClick={() => void deleteOpenMeeting()}>确认删除这场会议</button>
            <button type="button" className="cm-p-link" disabled={busy} onClick={() => setConfirmDelete(false)}>取消</button>
          </>
          : <button type="button" className="cm-p-link" disabled={busy} onClick={() => setConfirmDelete(true)}>删除这场会议</button>)}
      </header>
      {closeDraft && <div role="alert" data-testid="meeting-close-draft">
        <p>{closeDraft}</p>
        <button type="button" style={btnStyle(false)} onClick={() => setCloseDraft("")}>继续编辑</button>
        <button type="button" disabled={busy || closing || capturing} style={linkBtn} onClick={() => {
          leaveDraftOnce.current = true
          if (props.registerBeforeClose) props.onClose()
          else void requestCloseRef.current().then(allowed => { if (allowed) props.onClose() })
        }}>{props.purpose ? "保留在当前页面并收起" : "放弃未保存的修改并收起"}</button>
      </div>}
      {meetingId && !capturing && !loadingMeeting && <MeetingLocalRecordings key={meetingId} meetingId={meetingId} connected={companionConnected} active={props.active} />}
      {!capturing && !loadingMeeting && <MeetingEndedLine text={endedRetention && endedRetention.meetingId === meetingId ? endedRetention.text : null} />}
      {props.purpose === "meeting" && <RecentWorkbenchMeetings connected={companionConnected} active={props.active} recording={capturing} limit={null} title="历史会议"
        onSelect={id => { void openListedMeeting(id) }} onDeleted={id => { if (meetingIdRef.current === id) forgetOpenMeeting() }} />}
      <section ref={assistantRoot} aria-label="会议资料与实时整理" />
      {hasCaptureControls && setup && !capturing && <section data-testid="meeting-preparation" aria-label="本次转写准备"
        style={{ display: "grid", gap: 6, border: `1px solid ${tokens.border}`, borderRadius: 8, padding: 10 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          <strong>{setup.done ? "转写与校订" : "本次转写准备"}</strong>
          <button type="button" disabled={busy} style={linkBtn} data-testid="meeting-prepare-open"
            onClick={() => void openPreparation()}>{setup.done ? "去桌面核对授权" : "去桌面准备"}</button>
          <button type="button" style={linkBtn} disabled={busy} onClick={() => setSetupRevision(n => n + 1)}>刷新状态</button>
        </div>
        <div role="status">{setup.status}</div>
        {!setup.done && !setup.file && !desktopInput && setup.stage !== "text" &&
          <label><input type="checkbox" disabled={busy} checked={keepAudio} onChange={e => setKeepAudio(e.target.checked)} />
            保留本次麦克风录音{setup.audioGranted ? "（桌面已允许）" : "（可选）"}</label>}
        {!setup.mismatch && <div style={{ color: tokens.textSecondary, fontSize: 12, lineHeight: 1.5 }}>
          {setup.stage !== "text" && <div>{setup.groupHint}</div>}
          <div>{setup.editHint}</div>
        </div>}
        {view !== "materials" && importStatus && <div role="status">{importStatus}</div>}
        {setup.groupReady && <button type="button" style={linkBtn} disabled={busy}
          onClick={() => { setView("materials"); const el = speakerTools.current
            if (el) { el.open = true; requestAnimationFrame(() => el.scrollIntoView({ block: "center" })) } }}>查看分组选项</button>}
      </section>}
      {hasCaptureControls && <div className="meeting-capture-actions" data-recording={capturing}>
        {!capturing && !setup?.done && setup?.stage !== "text" && MeetingCaptureNotices({
          outbound: meetingOutboundNotice(liveTarget),
          retention: retentionNotice,
          startDisabled: busy || !!startBlocker,
          startLabel: setup?.file ? "选择录音文件" : desktopStream ? "确认外部转写" : desktopInput ? "准备桌面会议录制" : (setup ? !keepAudio : props.purpose === "transcribe") ? "开始转写" : "开始录制",
          startTitle: startBlocker || undefined,
          startStyle: btnStyle(true),
          blocker: startBlocker === setup?.status ? "" : startBlocker,
          onStart: () => setup?.file ? audioFileRef.current?.click() : void startLiveCapture(),
        })}
        {capturing && <strong className="meeting-recording-status">
          <i aria-hidden="true" /><span role="status">{capturePhase === "starting" ? "准备采集" : capturePhase === "stopping" ? "正在结束" : "正在录制"}</span>
          <time>{formatElapsed(elapsedMs)}</time>
          {refinePending > 0 && <small>AI 纠错中（{refinePending}）</small>}
        </strong>}
        {capturing && <div className="meeting-action-buttons">
            {props.purpose !== "transcribe" && <button
              type="button"
              data-testid="meeting-stop-and-generate"
              onClick={() => stopLiveCapture(true)}
              style={btnStyle(true)}
            >
              结束并生成纪要
            </button>}
            <button
              type="button"
              data-testid="meeting-stop-capture"
              onClick={() => stopLiveCapture(false)}
              style={btnStyle(false)}
            >
              {props.purpose === "transcribe" ? "停止转写" : "仅结束录制"}
            </button>
            <button type="button" data-testid="meeting-cancel-unprocessed" onClick={() => { wantGenerateRef.current = false; setPhase("stopping"); adapterRef.current?.abort() }} style={btnStyle(false)}>
              取消未处理音频
            </button>
        </div>}
      </div>}
      <nav className="meeting-views" aria-label="会议内容">
        {([["transcript","转写"],["minutes","AI 纪要"],["chapters","章节"],["materials","材料与设置"]] as const).filter(([key]) => key !== "chapters" || chapters.length > 0 || view === key).map(([key,label]) =>
          <button type="button" key={key} aria-pressed={view === key} onClick={() => setView(key)}>{label}</button>)}
      </nav>
      {closing && <div role="status" aria-live="polite">正在保存最后一段转写，完成后收起…</div>}

      {!showingDocument && privacyNotice}

      <div hidden={!hasCaptureControls}>
      <div className="meeting-configuration" data-capturing={capturing}><label className="meeting-title-field">
        会议名称
        <input
          value={title}
          onChange={(e) => setTitle(e.target.value)}
          placeholder="可选"
          disabled={capturing}
          style={{
            display: "block",
            width: "100%",
            marginTop: 4,
            padding: "6px 8px",
            borderRadius: 6,
            border: `1px solid ${tokens.border}`,
            background: tokens.bg,
            color: tokens.text,
            boxSizing: "border-box",
          }}
        />
      </label>

      <div
        data-testid="meeting-capture-bar"
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: 8,
          alignItems: "center",
          padding: "8px 10px",
          borderRadius: 8,
          border: `1px solid ${capturing ? tokens.accent : tokens.border}`,
          background: tokens.bg,
        }}
      >
        {!capturing && <strong>录制设置</strong>}
        <span style={{ fontSize: 11, color: tokens.textSecondary }}>{externalLive ? liveTarget?.model + " · 按段转写" : setup && !liveModelReady ? "本机转写" : localReadyLabel}</span>
        <button type="button" hidden={capturing} data-testid="meeting-open-voice-settings" disabled={capturing || busy}
          onClick={() => dispatch({ type: "OPEN_SETTINGS_SECTION", section: "model-meeting-transcribe" })} style={linkBtn}>会议转写设置</button>
        {!setup && !externalLive && (!liveModelReady || !localBinaryReady) && <button type="button" disabled={capturing || busy}
          onClick={() => dispatch({ type: "OPEN_SETTINGS_SECTION", section: "input-dictation-engine" })} style={linkBtn}>本机组件与模型</button>}
        {!externalLive && !localEngineReady && <button type="button" data-testid="meeting-enable-local-stt"
          disabled={enablingLocal || !companionConnected || !localModelReady || !localBinaryReady || !state.voicePrivacyAckV2}
          onClick={() => {
            setEnablingLocal(true); setError(null)
            chrome.runtime.sendMessage({ type: "voice.model.set_engine", engine: "local", privacy_ack_v2: true, source: "settings" }, reply => {
              if (chrome.runtime.lastError || reply?.ok === false || reply?.sent === false) { setEnablingLocal(false); setError("启用请求未发送，请检查桌面端连接") }
            })
          }} style={btnStyle(false)}>{enablingLocal ? "正在启用…" : "启用本机转写"}</button>}
        {softCapHint && capturing && (
          <span style={{ fontSize: 11, color: tokens.warning }}>
            已超过 {Math.round(MEETING_LIVE_SOFT_CAP_MS / 60_000)} 分钟软提示（硬上限{" "}
            {Math.round(MEETING_LIVE_HARD_CAP_MS / 60_000)} 分钟）
          </span>
        )}
        {state.dictationCaptureActive && !capturing && (
          <span style={{ fontSize: 11, color: tokens.danger }}>听写占用中</span>
        )}
      </div>

      <div className="meeting-setup" hidden={capturing}>
        <button type="button" disabled={busy || capturing} onClick={createMeeting} style={btnStyle(false)}>
          新建会议会话
        </button>
        {props.purpose && <label>采集来源 <select value={inputSource} disabled={capturing || busy} onChange={event => {
          setPendingTarget(null); setDesktopMessage(""); updateDesktopSurface(null); setInputSource(event.target.value === "desktop" ? "desktop" : "microphone")
        }}>
          <option value="microphone">仅麦克风</option>
          <option value="desktop">外部会议窗口或整个屏幕</option>
        </select></label>}
        {desktopInput && <label>画面来源 <select data-testid="meeting-desktop-source" value={desktopSource} disabled={capturing || busy}
          onChange={event => {
            setPendingTarget(null); setDesktopMessage(""); updateDesktopSurface(null)
            setDesktopSource(event.target.value === "window" ? "window" : "monitor")
          }}>
          <option value="monitor">整个桌面（默认，系统选屏）</option>
          <option value="window">指定窗口</option>
        </select></label>}
        {desktopInput && <label><input type="checkbox" checked={includeMicrophone} disabled={capturing || busy}
          onChange={event => { setPendingTarget(null); setIncludeMicrophone(event.target.checked) }} /> 同时录制我的麦克风</label>}
        {desktopInput && <label><input type="checkbox" checked={retainFrames} disabled={capturing || busy}
          onChange={e => {
            setRetainFrames(e.target.checked)
            try { localStorage.setItem("cmspark-meeting-retain-frames", e.target.checked ? "1" : "0") } catch { /* storage unavailable */ }
          }} /> 保留画面要点（本机）</label>}
        <label>转写语言 <select value={meetingOnDevice ? "system" : liveLang} disabled={meetingOnDevice || capturing || busy} onChange={event => setLiveLang(event.target.value)}>
          {meetingLanguages.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </select></label>


      </div>
      </div>

      </div>
      {desktopInput && <p>{macSystemAudioNote
        ? `保存后可在「会议回放」播放录屏。${macSystemAudioNote}`
        : "录屏含所选声音，保存后可在「会议回放」播放。若窗口未提供声音，可选择整个屏幕并共享系统声音。系统声音也可能包含其他应用和通知。"}</p>}
      {desktopInput && <div role="status" data-testid="meeting-desktop-source-status">
        {desktopSurface && capturing
          ? `实际画面来源：${desktopMeetingSurfaceLabel(desktopSurface)}${desktopAudioScope ? ` · 实际声音：${desktopAudioScope}` : ""}`
          : `本次请求：${desktopMeetingSurfaceLabel(desktopSource)}；仍需在系统选择器中确认，不会跳过系统授权。`}
      </div>}
      {desktopMessage && <p role="status">{desktopMessage}</p>}
      {capturing && desktopInput && retainFrames && <>
        {frameStatus && <p role="status">已保存 {frameStatus.saved} 张
          {frameStatus.lastTimeMs != null && ` · 最后一张 ${formatElapsed(frameStatus.lastTimeMs)}`}
          {frameStatus.state === "limit" ? " · 已达本场留存上限" : frameStatus.state === "unavailable" ? " · 画面采样不可用" : ""}
          {frameStatus.skippedBusy > 0 && ` · 写入期间跳过 ${frameStatus.skippedBusy} 次`}
          {(frameStatus.encodeErrors + frameStatus.writeErrors + frameStatus.oversized + frameStatus.notReady + frameStatus.empty) > 0 &&
            ` · 未就绪 ${frameStatus.notReady}，空帧 ${frameStatus.empty}，编码失败 ${frameStatus.encodeErrors}，写入失败 ${frameStatus.writeErrors}，超限 ${frameStatus.oversized}`}</p>}
        <button type="button" disabled={capturePhase !== "recording" || frameStatus?.state !== "sampling"}
          onClick={() => continuousRef.current?.actor.markFrame()}>标记当前画面</button>
      </>}
      {chooseDesktop && capturePhase === "starting" && <button type="button" style={btnStyle(true)} onClick={chooseDesktop}>
        {desktopSource === "monitor" ? "在系统选择器中选择整个桌面" : "在系统选择器中选择指定窗口"}
      </button>}
      {microphoneFallback && capturePhase === "starting" && <section aria-label="选择无共享声音时的录音范围" data-testid="meeting-microphone-fallback"
        style={{ display: "grid", gap: 6, padding: 8, border: `1px solid ${tokens.border}`, borderRadius: 6 }}>
        <p style={{ margin: 0, fontSize: 12 }}>所选画面没有共享声音。继续将只录下画面和你的麦克风，不会录到对方声音；也可以取消后重新选择共享来源。</p>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <button type="button" data-testid="meeting-microphone-fallback-confirm" style={btnStyle(true)} onClick={() => {
            const answer = microphoneFallback
            setMicrophoneFallback(null)
            setDesktopMessage("已确认仅录制画面和我的麦克风，正在请求麦克风权限…")
            answer(true)
          }}>仅画面+我的麦克风</button>
          <button type="button" data-testid="meeting-microphone-fallback-cancel" style={btnStyle(false)} onClick={() => {
            const answer = microphoneFallback
            setMicrophoneFallback(null)
            fallbackDeclinedRef.current = true
            answer(false)
          }}>取消重选</button>
        </div>
      </section>}
      {pendingTarget && externalLive && <MeetingSendConfirm
        label="确认实时会议转写"
        copy={meetingLiveConfirmation(audioScope, liveTarget?.normalizedUrl || "", liveTarget?.model || "")}
        confirmLabel={`确认发送${audioScope}并开始`}
        confirmStyle={btnStyle(true)}
        cancelStyle={linkBtn}
        onConfirm={() => void startLiveCapture(true)}
        onCancel={() => setPendingTarget(null)}
      />}
      {captureBusy && <button type="button" style={linkBtn} onClick={focusWorkbenchCaptureOwner}>返回正在录制的工作台</button>}
      {continuousStatus && <details><summary>{capturing ? "转写进度" : "录制详情"}</summary><div role="status" aria-live="polite" data-testid="meeting-queue-status" style={{ fontSize: 12, color: tokens.textSecondary }}>
        {capturePhase === "recording" ? "采集中" : continuousStatus.phase === "finished" || continuousStatus.phase === "failed" ? "采集已停止" : "已停采，正在排空"}
        {continuousStatus.inflight_segment !== null ? ` · 识别第${continuousStatus.inflight_segment + 1}段` : ""}
        {` · 积压 ${Math.max(0, (continuousStatus.server_received_end - continuousStatus.committed_end) / 16000).toFixed(1)} 秒 · 已处理到 ${(continuousStatus.processed_end / 16000).toFixed(1)} 秒 · 原稿 ${continuousStatus.saved_text_segments} 段已保存`}
        {continuousStatus.eta_seconds === null ? " · 预计延迟未知" : ` · 若现在停止，预计约 ${Math.ceil(continuousStatus.eta_seconds)} 秒排空`}
        {continuousStatus.high_water ? " · 接近积压上限" : ""}
        {continuousStatus.stop_reason && continuousStatus.stop_reason !== "user_stop" ? ` · 提前停采：${meetingCaptureStopLabel(continuousStatus.stop_reason)}` : ""}
      </div></details>}

      <div hidden={showingDocument} role="status" data-testid="meeting-source-range" style={{ fontSize: 11, color: tokens.textSecondary }}>{captureSourceLabel}</div>

      {view === "chapters" && <section aria-label="会议章节">
        {chapters.map(chapter => <button type="button" key={chapter.index} className="meeting-chapter" onClick={() => {
          setView("transcript"); setReadingOriginal(true); setFocusTurn(chapter.index)
        }}><time>{turnTime(chapter.time)}</time><span>{chapter.title}</span></button>)}
      </section>}
      <div hidden={view !== "materials"}>
      {meetingId && props.active !== false && !capturing && !closing && !loadingMeeting && <MeetingVisualReview
        key={meetingId + ":" + state.codingHistoryConnectionRevision} meetingId={meetingId} connected={companionConnected}
        focus={frameFocus} openSettings={() => dispatch({ type: "OPEN_SETTINGS_SECTION", section: "model-meeting-visual" })}
        onChange={() => { if (minutesMd) setMinutesStale(true); if (minutesConfirmation) cancelMinutesConfirmation() }} />}
      <details open><summary>录音导入与参考资料</summary>
      <section aria-label="会议材料" data-testid="meeting-materials" style={{ border: `1px solid ${tokens.border}`, borderRadius: 8, padding: 10 }}>
        <div style={{ display: "flex", flexWrap: "wrap", gap: 8, marginTop: 8 }}>
          <button type="button" data-testid="meeting-import-audio" disabled={busy || capturing || !ack || !!setup?.fileBlocker || !!setup && !state.voicePrivacyAckV2}
            onClick={() => audioFileRef.current?.click()} style={btnStyle(false)}>导入录音</button>
          {setup?.fileBlocker && <span>{setup.fileBlocker}</span>}
          <button type="button" disabled={busy || capturing} style={linkBtn}
            onClick={() => dispatch({ type: "OPEN_SETTINGS_SECTION", section: "model-meeting-transcribe" })}>转写服务</button>
          <button type="button" data-testid="meeting-import-reference" disabled={busy || capturing}
            onClick={() => referenceFileRef.current?.click()} style={btnStyle(false)}>导入参考笔记</button>
          {importDoneRef.current && !importApproval && <button type="button" data-testid="meeting-import-abort" onClick={() => {
            importAbortRef.current = true; importControllerRef.current?.abort(); setImportStatus("正在中止导入…")
          }} style={btnStyle(false)}>中止导入</button>}
        </div>
        <p style={{ fontSize: 11, color: tokens.textSecondary, margin: "8px 0" }}>支持浏览器可解码的 WAV、MP3、M4A、OGG，音频最多 200 MB、3 小时。{nativeGrouping ? "请在空白会议中导入，每次允许一份录音。" : "录音追加到现有转写。"}参考笔记支持 Word（.docx）、Markdown、文本，单文件最多 7 MB；它不会替换转写，也不会作为会议发言。</p>
        <label style={{ display: "block", fontSize: 12 }}>参考笔记（可直接输入）
          <textarea data-testid="meeting-reference-input" aria-label="参考笔记" value={referenceNotes} maxLength={100_000}
            disabled={busy || closing} rows={3} placeholder="人名、术语、议程或自己的会议笔记。明确生成纪要时才作为参考发送给已配置的 LLM。"
            onChange={event => { setReferenceNotes(event.target.value); referenceDirtyRef.current = true; setReferenceStatus(setup ? "笔记已修改，获本场授权后可在收起时保存" : "笔记已修改，生成或收起前会保存") }}
            style={{ width: "100%", boxSizing: "border-box", marginTop: 5, padding: 8, borderRadius: 6,
              border: `1px solid ${tokens.border}`, background: tokens.bg, color: tokens.text, fontFamily: "inherit", resize: "vertical" }} />
        </label>
        <div data-testid="meeting-reference-status" role="status" style={{ fontSize: 11, color: tokens.textSecondary }}>
          {referenceName ? `来源：${referenceName} · ` : referenceNotes ? "来源：手动笔记 · " : ""}{referenceStatus}
        </div>
        {importApproval && <MeetingSendConfirm
          label="确认发送导入录音"
          copy={importApproval.copy}
          confirmLabel="确认发送并转写"
          confirmStyle={btnStyle(true)}
          cancelStyle={btnStyle(false)}
          sectionStyle={{ marginTop: 8, fontSize: 12 }}
          onConfirm={() => importApproval.finish(true)}
          onCancel={() => importApproval.finish(false)}
        />}
        {importStatus && <div data-testid="meeting-import-status" role="status" style={{ fontSize: 11, marginTop: 6 }}>{importStatus}</div>}
        <input ref={referenceFileRef} data-testid="meeting-reference-file" type="file" accept=".txt,.md,.docx" style={{ display: "none" }} onChange={event => {
          const file = event.target.files?.[0] || null; event.target.value = ""; void onImportReferenceFile(file)
        }} />
      </section></details>

      <div
        data-testid="meeting-live-options"
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: 12,
          fontSize: 11,
          color: tokens.textSecondary,
          alignItems: "center",
        }}
      >
        <label
          style={{ display: "flex", gap: 4, alignItems: "center", cursor: "pointer" }}
          title="段末将转写发给已配置 LLM 做 correct_only 纠错（同听写 ASR 纠错开关）。开启实时纪要后，本次纠错由会议模型处理"
        >
          <input
            type="checkbox"
            data-testid="meeting-asr-refine"
            checked={state.asrRefinerEnabled === true}
            disabled={capturing}
            onChange={(e) =>
              dispatch({ type: "SET_ASR_REFINER_ENABLED", enabled: e.target.checked })
            }
          />
          录制 AI 纠错建议（参考上文）
        </label>
        <label
          style={{ display: "flex", gap: 4, alignItems: "center", cursor: "pointer" }}
          title="结束录制后自动按静音/段落规则切分转写"
        >
          <input
            type="checkbox"
            data-testid="meeting-auto-segment-stop"
            checked={autoSegmentOnStop}
            onChange={(e) => setAutoSegmentOnStop(e.target.checked)}
          />
          结束时智能分段
        </label>
        {state.asrRefinerEnabled === true && (
          <span style={{ fontSize: 10, color: tokens.warning }}>
            由当前对话模型纠错，失败时保留原文
          </span>
        )}
      </div>

      {/* Mtg2: speaker + import */}
      <details
        ref={speakerTools}
        data-testid="meeting-mtg2-tools"
        style={{
          display: "flex",
          flexDirection: "column",
          gap: 8,
          padding: 10,
          borderRadius: 8,
          border: `1px solid ${tokens.border}`,
          background: tokens.bg,
        }}
      >
        <summary style={{ cursor: "pointer", marginBottom: 8 }}>说话人、分段与转写导入</summary>
        <label style={{ fontSize: 11, color: tokens.textSecondary }}>
          默认说话人标签（录制/导入 STT 追加时使用；可整表批量）
          <input
            data-testid="meeting-default-speaker"
            value={defaultSpeaker}
            onChange={(e) => setDefaultSpeaker(e.target.value)}
            placeholder='如「我」或「张三」'
            disabled={capturing}
            style={{
              display: "block",
              width: "100%",
              marginTop: 4,
              padding: "6px 8px",
              borderRadius: 6,
              border: `1px solid ${tokens.border}`,
              background: tokens.bgElevated,
              color: tokens.text,
              boxSizing: "border-box",
              fontSize: 12,
            }}
          />
        </label>
        <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
          <label style={{ fontSize: 11, color: tokens.textSecondary }}>
            {nativeGrouping ? "声音组数" : "聚类 K"}
            <select
              data-testid="meeting-diarize-k"
              value={diarizeK}
              disabled={busy || capturing}
              onChange={(e) => setDiarizeK(Math.min(6, Math.max(0, Number(e.target.value) || 0)))}
              style={{ marginLeft: 4, fontSize: 12 }}
            >
              <option value={0}>自动</option>
              <option value={2}>2</option>
              <option value={3}>3</option>
              <option value={4}>4</option>
              <option value={5}>5</option>
              <option value={6}>6</option>
            </select>
          </label>
          <span style={{ fontSize: 10, color: tokens.textSecondary }}>
            {externalLive ? "外部转写请手动署名。声音分组仅用于本机转写。" :
              setup ? setup.groupHint :
              nativeGrouping ? "开始转写前，请在桌面选择声学分组或 3D-Speaker。自动尝试 2 至 6 组，结果需复核。" :
              "「自动」按说话人嵌入聚类估计人数（本机 · 实验 · 只标发言人N，非身份识别）"}
          </span>
          {!nativeGrouping && <label style={{ fontSize: 11, color: tokens.textSecondary, display: "flex", gap: 4, alignItems: "center" }}>
            <input
              type="checkbox"
              checked={autoDiarizeAfterImport}
              disabled={busy || capturing}
              onChange={(e) => setAutoDiarizeAfterImport(e.target.checked)}
            />
            音频导入后自动标（实验）
          </label>}
        </div>
        <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
          <button
            type="button"
            data-testid="meeting-silence-cut"
            disabled={busy || capturing || !ack}
            onClick={applySilenceCut}
            style={btnStyle(false)}
            title="按空行/句号/长度软切分段（非说话人识别）"
          >
            智能分段
          </button>
          <button
            type="button"
            data-testid="meeting-bulk-speaker"
            disabled={busy || capturing || !ack}
            onClick={bulkLabelSpeaker}
            style={btnStyle(false)}
          >
            全部标为默认
          </button>
          {nativeGrouping ? <button type="button" data-testid="meeting-native-group"
            disabled={busy || capturing || !ack || !meetingId || externalLive || !!setup && !setup.groupReady}
            onClick={() => void groupDesktopSpeech()} style={btnStyle(false)}
            title="只根据已授权的临时声学特征分组，保留原稿和已有署名，结果需人工复核。">
            声音分组（实验）
          </button> : <>
          <button
            type="button"
            data-testid="meeting-auto-diarize-audio"
            disabled={busy || capturing || !ack}
            onClick={() => runAutoDiarize("embedding")}
            style={btnStyle(true)}
            title="上传音频段 → 本机 ONNX 说话人嵌入 + 聚类；只标匿名发言人N，非身份识别（需先在 设置 → 输入与语音 → 听写方式 下载说话人分离模型）"
          >
            自动标说话人
          </button>
          <button
            type="button"
            data-testid="meeting-auto-diarize-legacy"
            disabled={busy || capturing || !ack}
            onClick={() => runAutoDiarize("audio_cluster")}
            style={btnStyle(false)}
            title="旧版回退：上传音频段 → 本机 3 维声学特征 + 聚类（区分度低 · 实验性 · 无需下载模型）；只标匿名发言人N，非身份识别"
          >
            旧版 3 维（区分度低）
          </button>
          <button
            type="button"
            data-testid="meeting-auto-diarize-text"
            disabled={busy || capturing || !ack}
            onClick={() => runAutoDiarize("text_gap")}
            style={btnStyle(false)}
            title="弱：按行交替发言人N，非声学"
          >
            弱标（交替）
          </button>
          </>}
          <button
            type="button"
            data-testid="meeting-import-text"
            disabled={busy || capturing || !ack}
            onClick={() => textFileRef.current?.click()}
            style={btnStyle(false)}
          >
            上传转写文件
          </button>
        </div>
        <input
          ref={textFileRef}
          type="file"
          accept=".txt,.md,text/plain,text/markdown"
          style={{ display: "none" }}
          onChange={(e) => {
            const f = e.target.files?.[0] || null
            e.target.value = ""
            void onImportTextFile(f)
          }}
        />
        <input
          ref={audioFileRef}
          type="file"
          accept="audio/*,.wav,.mp3,.m4a,.ogg,.webm"
          style={{ display: "none" }}
          onChange={(e) => {
            const f = e.target.files?.[0] || null
            e.target.value = ""
            void onImportAudioFile(f)
          }}
        />
        <div style={{ fontSize: 10, color: tokens.textSecondary, lineHeight: 1.4 }}>
          「自动标说话人」= 本机段特征 k-means → 匿名「发言人N」，
          <strong>不是</strong>身份识别，也非 Otter 级 SLA。默认覆盖已有标签（可再手改）。
          弱标仅按行交替。系统混音见 parking 调研。
        </div>
      </details>

      <details style={{ fontSize: 12 }}>
        <summary style={{ cursor: "pointer", color: tokens.textSecondary }}>
          纪要模板（可选）
        </summary>
        <p style={{ fontSize: 10, color: tokens.textSecondary, margin: "6px 0" }}>
          模板只约束输出结构；不会改变「不得臆造」规则。生成时把转写文本发给已配置 LLM。
        </p>
        <textarea
          value={templateMd}
          onChange={(e) => {
            const v = e.target.value
            setTemplateMd(v)
            templateMdRef.current = v
          }}
          placeholder={"### TL;DR\n\n### 决议\n\n### 待办\n\n### 风险 / 开放问题"}
          rows={5}
          style={{
            marginTop: 4,
            width: "100%",
            minHeight: 80,
            padding: 8,
            borderRadius: 6,
            border: `1px solid ${tokens.border}`,
            background: tokens.bg,
            color: tokens.text,
            resize: "vertical",
            boxSizing: "border-box",
            fontFamily: "inherit",
            fontSize: 12,
            lineHeight: 1.45,
          }}
        />
        <button
          type="button"
          onClick={() => {
            setTemplateMd("")
            templateMdRef.current = ""
            saveMeetingTemplate("")
          }}
          style={{
            marginTop: 6,
            fontSize: 11,
            padding: "4px 8px",
            borderRadius: 4,
            border: `1px solid ${tokens.border}`,
            background: tokens.bg,
            color: tokens.textSecondary,
            cursor: "pointer",
          }}
        >
          恢复默认
        </button>
      </details>

      </div>
      <div hidden={view !== "transcript"} className="meeting-transcript-pane">
      {capturing && <h2>实时转写</h2>}
      {turns.length > 0 && <button type="button" style={linkBtn} onClick={() => setReadingOriginal(!readingOriginal)}>
        {readingOriginal ? "查看编辑稿" : "查看带时间的原始发言"}
      </button>}
      {(readingOriginal) && turns.length > 0 && <div ref={transcriptList} aria-label="原始发言">
        {turns.map((turn, index) => <div className="meeting-turn" key={turn.segment_id ?? index} tabIndex={-1} data-turn-index={index}>
          <small>{[turn.speaker, typeof turn.t0 === "number" ? turnTime(turn.t0) : ""].filter(Boolean).join(" · ")}</small><p>{turn.text}</p>
        </div>)}
      </div>}
      <div hidden={(readingOriginal) && turns.length > 0}>
      <label style={{ fontSize: 12, flex: 1, display: "flex", flexDirection: "column" }}>
        转写编辑稿
        <textarea
          data-testid="meeting-transcript"
          aria-label="转写编辑稿"
          disabled={!!importDoneRef.current || closing}
          value={transcript}
          onChange={(e) => {
            transcriptDirtyRef.current = true
            linePcmRef.current = []
            setTranscript(e.target.value)
          }}
          placeholder="粘贴会议转写，或开始录制/上传后自动填入…&#10;张三: 第一段&#10;&#10;李四: 第二段"
          rows={8}
          style={{
            marginTop: 4,
            width: "100%",
            flex: 1,
            minHeight: 120,
            padding: 8,
            borderRadius: 6,
            border: `1px solid ${tokens.border}`,
            background: tokens.bg,
            color: tokens.text,
            resize: "vertical",
            boxSizing: "border-box",
            fontFamily: "inherit",
            fontSize: 12,
            lineHeight: 1.45,
          }}
        />
        {capturing ? (
          <div
            data-testid="meeting-interim"
            style={{
              marginTop: 6,
              padding: "8px 10px",
              borderRadius: 8,
              background: tokens.accentSoft,
              border: `1px solid ${tokens.accentBorderSoft}`,
              fontSize: 13,
              color: tokens.accentText,
              lineHeight: 1.45,
              maxHeight: 96,
              overflow: "auto",
              whiteSpace: "pre-wrap",
            }}
          >
            {continuousRef.current
              ? (capturePhase === "starting" ? "正在准备持续采集…" : capturePhase === "stopping" ? "已停止采集，正在依次识别并保存已收到的音频…" : "正在收音，识别完成后按段显示字幕") + (refinePending > 0 ? ` · AI 纠错中(${refinePending})` : "")
              : meetingLiveInterimHint({ phase: capturePhase, interimText, nearRealtime, refinePending })}
          </div>
        ) : null}
      </label>

      </div>
      {meetingId && props.purpose && <MeetingTranslation key={meetingId} meetingId={meetingId} />}
      {originalTranscript && <details data-testid="meeting-original-transcript">
        <summary>原始识别稿（不随编辑或 AI 校正更改）</summary>
        <pre style={materialPre}>{originalTranscript}</pre>
      </details>}

      {liveCorrections.length > 0 && <details data-testid="meeting-live-corrections">
        <summary>录制 AI 纠错建议 · {liveCorrections.length} 条（原文保留）</summary>
        {liveCorrections.map((suggestion, index) => <div key={index} style={{ padding: 8, borderBottom: `1px solid ${tokens.border}` }}>
          <div>原文：{suggestion.original}</div><div>建议：{suggestion.replacement}</div>
        </div>)}
      </details>}

      {setup?.done && !setup.editReady && <span role="status">{setup.editHint}</span>}
      <button type="button" disabled={busy || !ack || capturing || closing || !companionConnected || !transcript.trim() || !!setup && !setup.editReady} onClick={saveTranscript} style={btnStyle(false)}>
        保存转写
      </button>
      <div role="status" aria-live="polite" data-testid="meeting-save-status">{status.startsWith("已保存") || status.startsWith("正在保存") ? status : ""}</div>
      </div>
      {view === "minutes" && !minutesMd && <p>{transcript.trim() ? "逐字稿已就绪，可以生成会议纪要。" : "开始录制或导入逐字稿后，可以生成会议纪要。"}</p>}
      {view === "minutes" && <div className="meeting-report-actions" data-testid="meeting-knowledge-export">
        <button type="button" data-testid="meeting-export-knowledge" style={linkBtn}
          disabled={meetingKnowledgeExportDisabled({ minutes: !!minutesMd, transcript: !!transcript.trim(), busy: busy || knowledgeBusy || capturing, connected: companionConnected })}
          onClick={startKnowledgeExport}>
          {knowledgeBusy ? "正在核对沉淀范围…" : "沉淀到知识库"}
        </button>
        {knowledgeStatus && <span role="status" data-testid="meeting-knowledge-status">{knowledgeStatus}</span>}
      </div>}
      {view === "minutes" && knowledgeConfirm && <section aria-label="确认沉淀到知识库" data-testid="meeting-knowledge-confirm" style={{ display: "grid", gap: 6, padding: 8, border: `1px solid ${tokens.border}`, borderRadius: 6 }}>
        <strong>确认沉淀到知识库</strong>
        {knowledgeExportConfirmLines(knowledgeConfirm.prepared.material).map((line, index) => <span key={index}>{line}</span>)}
        <button type="button" style={btnStyle(true)} onClick={confirmKnowledgeExport}>确认写入知识库</button>
        <button type="button" style={btnStyle(false)} onClick={() => setKnowledgeConfirm(null)}>取消</button>
      </section>}
      {view === "minutes" && !capturing && (frameStatus?.saved ?? 0) > 0 && !minutesDetails?.visual_sources?.length &&
        <p role="status" data-testid="meeting-frames-unanalyzed">本场保留了 {frameStatus!.saved} 张关键画面但尚未分析，纪要目前仅为文字；分析后生成即可图文混排。
          {" "}<button type="button" style={linkBtn} onClick={() => setView("materials")}>去分析画面</button></p>}
      {view === "minutes" && !capturing && includeVisual && !(minutesDetails?.visual_sources?.length) && frameStatus?.saved === 0 && transcript.trim() &&
        <p role="status" data-testid="meeting-no-visual-evidence">本场没有画面证据，纪要仅为文字；录制视频时保留画面要点并完成画面分析后可图文混排。</p>}

      {error && (
        <div style={{ color: tokens.danger, fontSize: 12 }} role="alert">
          {error}
          {failedGenerationMeeting && failedGenerationMeeting === meetingId && <button type="button" disabled={busy} onClick={() => {
            setBusy(true)
            void persistenceRef.current.request(failedGenerationMeeting, "meeting.get", "meeting.get_result").then(saved => {
              if (mountedRef.current && saved.id === meetingIdRef.current) {
                acceptMinutesSnapshot(saved, true); setFailedGenerationMeeting(null); setError(null)
              }
            }).catch(cause => setError(cause.message)).finally(() => { if (mountedRef.current) setBusy(false) })
          }}>读取最新会议</button>}
        </div>
      )}

      {minutesMd && (
        <div hidden={view !== "minutes"} className="meeting-report">
          <div className="meeting-report-actions">
            {!props.purpose && <strong>{minutesDetails?.edited_at ? "会议纪要 · 已校订" : "会议纪要 · AI 草稿"}</strong>}
            {(minutesStale || minutesOptionsChanged) && <span data-testid="meeting-minutes-stale" role="status" style={{ color: tokens.warning, fontSize: 11 }}>材料或生成选项已修改 · 纪要待更新</span>}
            <button type="button" onClick={copyMinutes} style={linkBtn}>
              复制
            </button>
            <button
              type="button"
              onClick={() =>
                props.onSendToDraft(
                  minutesMd,
                  typeof minutesDetails?.source_taints === "number"
                    ? minutesDetails.source_taints
                    : undefined,
                )
              }
              style={linkBtn}
            >
              发送到对话草稿
            </button>
          </div>
          <div className="meeting-reading">
          {meetingId && minutesDetails?.revision && <MeetingMinutesEditor key={meetingId} meetingId={meetingId}
            markdown={minutesMd} revision={minutesDetails.revision} disabled={busy || capturing || !companionConnected}
            materialsDirty={transcriptDirtyRef.current || referenceDirtyRef.current} persistence={persistenceRef.current}
            onGuard={setMinutesDirty} onTurn={index => { setView("transcript"); setReadingOriginal(true); setFocusTurn(index) }}
            onSaved={acceptMinutesSnapshot} />}
          <MeetingMinutesDocument meetingId={meetingId} titleInWorkspace={!!props.purpose} title={title} markdown={minutesMd} generated={minutesDetails?.generated_at}
            sources={minutesDetails?.visual_sources} turns={turns}
            onFrame={source => { setView("materials"); setFrameFocus(old => ({ source, serial: (old?.serial ?? 0) + 1 })) }}
            onTurn={index => { setView("transcript"); setReadingOriginal(true); setFocusTurn(index) }} />
          </div>
          {typeof minutesDetails?.corrected_transcript === "string" && <details data-testid="meeting-corrected-transcript">
            <summary>校正稿（独立于原始转写）</summary><pre style={materialPre}>{minutesDetails.corrected_transcript}</pre>
          </details>}
          {Array.isArray(minutesDetails?.corrections) && minutesDetails.corrections.length > 0 && <details data-testid="meeting-correction-evidence">
            <summary>纠错依据 · {minutesDetails.corrections.length}</summary>
            {minutesDetails.corrections.map((entry: any, index: number) => <div key={index} style={{ margin: "8px 0" }}>
              <div>原文：{String(entry.original || "")}</div><div>校正：{String(entry.replacement || "")}</div>
              <div>参考摘录：{String(entry.reference_excerpt || "")}</div><div>{String(entry.reason || "")}</div>
            </div>)}
          </details>}
          {Array.isArray(minutesDetails?.reference_supplements) && minutesDetails.reference_supplements.length > 0 && <details data-testid="meeting-reference-supplements">
            <summary>参考笔记补充（不代表会议发言）</summary>
            {minutesDetails.reference_supplements.map((entry: any, index: number) => <p key={index}>{String(entry.reference_excerpt || "")} · {String(entry.reason || "")}</p>)}
          </details>}
          {Array.isArray(minutesDetails?.conflicts) && minutesDetails.conflicts.length > 0 && <details data-testid="meeting-reference-conflicts" open>
            <summary>转写与笔记存在冲突 · 请核对</summary>
            {minutesDetails.conflicts.map((entry: any, index: number) => <div key={index} style={{ margin: "8px 0" }}>
              <div>转写：{String(entry.transcript_excerpt || "")}</div><div>笔记：{String(entry.reference_excerpt || "")}</div><div>{String(entry.reason || "")}</div>
            </div>)}
          </details>}
          {typeof minutesDetails?.source_transcript === "string" && <details data-testid="meeting-minutes-source">
            <summary>本次生成使用的转写</summary><pre style={materialPre}>{minutesDetails.source_transcript}</pre>
          </details>}
        </div>
      )}
      {showingDocument && privacyNotice}
      <label hidden={view === "materials" || view === "chapters" || capturing || (view === "transcript" && !transcript.trim())}
        title="取消勾选即为「仅转写生成」，不会读取或发送已保存的画面证据"
        style={{ display: "flex", gap: 6, alignItems: "center", fontSize: 12, color: tokens.textSecondary }}>
        <input type="checkbox" data-testid="meeting-include-visual" checked={includeVisual} disabled={busy || capturing}
          onChange={event => { includeVisualRef.current = event.target.checked; setIncludeVisual(event.target.checked) }} />
        生成时包含画面证据（更完整但更慢）
      </label>
      <button type="button" hidden={view === "materials" || view === "chapters" || capturing || (view === "transcript" && !transcript.trim())} disabled={busy || minutesDirty || !ack || capturing || minutesCurrent || (!transcript.trim() && !meetingId)} onClick={generate}
        title={minutesCurrent ? "纪要已是最新；修改转写、参考笔记或模板后可重新生成" : undefined} style={btnStyle(true)}>
        {pendingGenerate ? MEETING_MINUTES_GENERATING_LABEL : minutesConfirmation ? "等待确认…" : generatingRef.current ? "核对材料与接收方…" : minutesMd ? (minutesCurrent ? "纪要已是最新" : "重新生成纪要") : "生成会议纪要"}
      </button>
      {minutesConfirmation && <section aria-label="确认纪要发送范围" style={{ display: "grid", gap: 6, padding: 8, border: `1px solid ${tokens.border}`, borderRadius: 6 }}>
        <strong>确认纪要接收方</strong>
        {minutesConfirmation.replacesEdited && <strong>生成成功后会覆盖当前已校订的纪要正文。</strong>}
        <span style={{ overflowWrap: "anywhere" }}>{minutesConfirmation.prepared.target.profile_name || minutesConfirmation.prepared.target.model_name} · {minutesConfirmation.prepared.target.base_url}</span>
        {minutesConfirmation.prepared.target.profile_name && <span>模型 {minutesConfirmation.prepared.target.model_name}</span>}
        <span>会发送逐字稿 {minutesConfirmation.prepared.material.transcript_chars} 字、纪要模板{minutesConfirmation.prepared.material.template_chars ? `（自定义 ${minutesConfirmation.prepared.material.template_chars} 字）` : "（默认）"}{minutesConfirmation.prepared.material.reference_chars ? `、参考笔记 ${minutesConfirmation.prepared.material.reference_chars} 字` : ""}。</span>
        {!!minutesConfirmation.prepared.material.selected?.length && <span>所选技能与知识 · {minutesConfirmation.prepared.material.selected.map(item => item.name).join("、")}</span>}
        {!!minutesConfirmation.prepared.material.visual_frames && <p>另发送 {minutesConfirmation.prepared.material.visual_frames} 条画面证据文字，共 {minutesConfirmation.prepared.material.visual_chars} 字。时间点 · {minutesConfirmation.prepared.material.visual_sources?.map(f => formatElapsed(f.timeMs)).join("、")}</p>}
        {minutesConfirmation.prepared.disclosure_required && (
          <div
            data-testid="meeting-minutes-disclosure-warning"
            style={{
              display: "grid",
              gap: 4,
              padding: 8,
              border: `1px solid ${tokens.dangerBorder}`,
              borderRadius: 6,
              color: tokens.danger,
              fontSize: 12,
            }}
          >
            <strong>接收方尚未授权所需外发类别</strong>
            <span>
              目标接收方：{minutesConfirmation.prepared.target.model_name} · {minutesConfirmation.prepared.target.base_url}
            </span>
            {!!minutesConfirmation.prepared.missing_disclosure_categories?.length && (
              <span>
                缺失授权：{minutesConfirmation.prepared.missing_disclosure_categories.join("、")}
              </span>
            )}
            <span>
              请先在桌面设置中为该精确接收方开启上述外发授权，然后点击「授权后重新核对」。
            </span>
          </div>
        )}
        <details><summary>预览本次文字</summary>
          <div style={{ maxHeight: 220, overflow: "auto", whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
            <strong>逐字稿</strong><div>{minutesConfirmation.text}</div>
            {minutesConfirmation.notes && <><strong>参考笔记 {minutesConfirmation.name}</strong><div>{minutesConfirmation.notes}</div></>}
            {minutesConfirmation.template && <><strong>自定义模板</strong><div>{minutesConfirmation.template}</div></>}
          </div>
        </details>
        {minutesConfirmation.prepared.disclosure_required ? (
          <button
            type="button"
            style={btnStyle(true)}
            onClick={() => {
              cancelMinutesConfirmation()
              void generate()
            }}
          >
            授权后重新核对
          </button>
        ) : (
          <button type="button" style={btnStyle(true)} onClick={confirmMinutes}>{minutesConfirmation.replacesEdited ? "确认发送并替换已校订纪要" : "确认发送并生成"}</button>
        )}
        <button type="button" style={btnStyle(false)} onClick={cancelMinutesConfirmation}>取消，保留文字</button>
      </section>}

      </fieldset>
    </div>
  )
}

const materialPre: CSSProperties = { whiteSpace: "pre-wrap", overflowWrap: "anywhere", maxHeight: 240, overflow: "auto", fontSize: 12, fontFamily: "inherit" }

function btnStyle(primary: boolean): CSSProperties {
  return {
    border: primary ? "none" : `1px solid ${tokens.border}`,
    background: primary ? tokens.actionPrimary : tokens.bgElevated,
    color: primary ? tokens.actionInk : tokens.text,
    borderRadius: 22,
    minHeight: 36,
    padding: "7px 13px",
    cursor: "pointer",
    fontSize: 13,
    fontWeight: 500,
  }
}

const linkBtn: CSSProperties = {
  border: "none",
  background: "transparent",
  color: tokens.accent,
  cursor: "pointer",
  fontSize: 11,
  textDecoration: "underline",
  padding: 0,
}
