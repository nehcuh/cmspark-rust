/** Voice input session types (M1) — ephemeral SM only. */

export type VoicePhase =
  | "unsupported"
  | "idle"
  | "starting"
  | "listening"
  | "processing"
  | "stopping"
  /** Dictation+ D1b: post-stop ASR Refiner in flight. */
  | "refining"
  | "error"

export type VoiceAbortReason =
  | null
  | "user"
  | "chat_abort"
  | "thread_switch"
  | "timeout"
  | "unmount"
  | "engine"

export type VoiceDraftRef = {
  id: string
  title: string
}

export type VoiceDraftProvenance = {
  privateMaterial?: boolean
  sourceTaints?: number
  threadRefs?: VoiceDraftRef[]
}

export type VoiceDestination = "composer" | "page"

/** Originating tab/document identity bound to a page-targeted PTT session (`R34-P0-03`). */
export type VoicePageTarget = {
  tabId: number
  url: string
  docId?: string
  targetToken?: string
  gestureId?: string
}

export type VoiceSessionState = {
  phase: VoicePhase
  sessionId: string | null
  baseText: string
  finals: string[]
  interim: string
  abortReason: VoiceAbortReason
  /** True once draft merge applied for this session */
  committed: boolean
  banner: string | null
  errorCode: string | null
  /** D1b: generation for ASR refine request/result. */
  refineGen: number | null
  /** D1b: raw merged draft after STT (before refine); for undo + dirty check. */
  rawSnapshot: string | null
  /** Owning thread ID bound to `rawSnapshot` so cross-thread switches cannot leak it (`R31-P0-01`). */
  rawSnapshotOwner?: string | null
  /** Complete draft provenance bound to `rawSnapshot` (`R31-P0-01`). */
  rawSnapshotProvenance?: VoiceDraftProvenance | null
  /** Session destination bound to `rawSnapshot` so page dictation never restores into composer (`R33-P1-01`). */
  rawSnapshotDestination?: VoiceDestination | null
  /** Originating browser tab/document bound to a page refine (`R34-P0-03`). */
  rawSnapshotPageTarget?: VoicePageTarget | null
  /** Effective base text used when `rawSnapshot` was created (reflects mid-recording composer edits, `R34-P1-03`). */
  rawSnapshotBaseText?: string | null
  /** Composer draft revision at `START_REFINE` to detect mid-refine ref/text changes (`R34-P1-03`). */
  rawSnapshotDraftRevision?: number | null
  /** Persisted partial-transcript warning when a trailing segment failed on Stop (`R41-P1-04`). */
  trailingSegmentWarning?: string | null
}

export type VoiceEvent =
  | { type: "FEATURE_UNSUPPORTED" }
  | { type: "USER_TOGGLE_START"; sessionId: string; baseText: string }
  | { type: "USER_TOGGLE_STOP" }
  /** Capture ended → upload/infer (listening → processing). Browser path skips this. `message` replaces the local "识别中" banner (external names the destination). */
  | { type: "CAPTURE_STOPPED"; message?: string }
  | { type: "CHAT_ABORT" }
  | { type: "THREAD_SWITCH" }
  /** Hard cap stop. code: timeout | continuous-timeout for banner copy. */
  | { type: "TIMEOUT"; code?: string }
  /** Dictation+ continuous: soft cap hint (still listening). */
  /** Dictation+ continuous: soft cap hint (still listening). Optional code for CTA (e.g. local_fallback). */
  | { type: "SOFT_CAP_HINT"; message: string; code?: string }
  /** External chat cancel. Survives CHAT_ABORT, which has already left listening. */
  | { type: "EXTERNAL_CANCEL"; message: string }
  | { type: "ENGINE_START" }
  | { type: "ENGINE_RESULT"; interim?: string; finalChunk?: string; postprocessed?: boolean }
  | { type: "ENGINE_ERROR"; code: string; message?: string }
  | { type: "ENGINE_END" }
  /** After raw merge: enter refining (refineGen assigned). */
  | {
      type: "START_REFINE"
      refineGen: number
      sessionId?: string
      rawSnapshot: string
      owner?: string | null
      provenance?: VoiceDraftProvenance | null
      destination?: VoiceDestination
      pageTarget?: VoicePageTarget | null
      baseText?: string | null
      draftRevision?: number | null
    }
  | { type: "REFINE_OK"; refineGen: number; text: string; unchanged?: boolean }
  | { type: "REFINE_FAIL"; refineGen: number; code?: string; message?: string }
  | { type: "CANCEL_REFINE" }
  /** Local continuous D1c: segment done; resume listening chrome. */
  | { type: "SEGMENT_CONTINUE" }
  | { type: "DISMISS_BANNER" }
  | { type: "CLEAR_RAW_SNAPSHOT" }
  | { type: "UNMOUNT" }

export function initialVoiceSession(supported: boolean): VoiceSessionState {
  return {
    phase: supported ? "idle" : "unsupported",
    sessionId: null,
    baseText: "",
    finals: [],
    interim: "",
    abortReason: null,
    committed: false,
    banner: null,
    errorCode: null,
    refineGen: null,
    rawSnapshot: null,
    rawSnapshotOwner: null,
    rawSnapshotProvenance: null,
    rawSnapshotDestination: null,
    rawSnapshotPageTarget: null,
    rawSnapshotBaseText: null,
    rawSnapshotDraftRevision: null,
    trailingSegmentWarning: null,
  }
}
