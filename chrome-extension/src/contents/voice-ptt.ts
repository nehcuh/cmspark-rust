// #258 new content-script injection surface (Plasmo contents/).
// host_permissions already includes <all_urls> — no new permission.
// Chord on an editable page field → Side Panel PTT (tier-2 insert).

import type { PlasmoCSConfig } from "plasmo"
import { eventMatchesChord, isPttReleaseEvent, parseHotkeyChord } from "../sidepanel/voice/hotkey-chord"
import { isEditableTarget } from "../sidepanel/voice/insert-target"
import {
  initialPtt,
  reducePtt,
  VOICE_PTT_ACCIDENTAL_MS,
  VOICE_PTT_DOUBLE_TAP_MS,
  type PttState,
} from "../sidepanel/voice/ptt-reducer"

export const config: PlasmoCSConfig = {
  matches: ["<all_urls>"],
  all_frames: false,
}

let enabled = false
let chordRaw = "Control+Shift+Space"
// Mirror the pure PTT state machine in the originating page so armed holds AND
// double-tap locked sessions retain focus-loss settlement until termination (`R41-P1-10`).
let pagePttState: PttState = initialPtt
let pagePttTimer: ReturnType<typeof setTimeout> | null = null
let pagePttTimerDeadlineAt: number | null = null
/**
 * Complete suspended page-gesture snapshot saved on `voice.ptt.reset` so a later
 * `voice.ptt.restore` from an idle view arriving in a separate extension message task
 * reconstructs the exact reducer state (`pressing`/`locked`), remaining 300ms hold
 * timer, Escape handling, and any intervening blur/keyup (`R50-P1-05`).
 */
let suspendedPagePtt: {
  gestureId: string
  state: PttState
  timerDeadlineAt: number | null
  blurredWhileSuspended: boolean
  releasedAtWhileSuspended: number | null
} | null = null
const clearPagePttTimer = () => {
  if (pagePttTimer) {
    clearTimeout(pagePttTimer)
    pagePttTimer = null
  }
  pagePttTimerDeadlineAt = null
}
const armPagePttTick = (until: number | null) => {
  clearPagePttTimer()
  if (until == null) return
  pagePttTimerDeadlineAt = until
  const wait = Math.max(0, until - Date.now())
  pagePttTimer = setTimeout(() => {
    pagePttTimer = null
    pagePttTimerDeadlineAt = null
    const minTickNow = pagePttState.phase === "holding" ? until : until + 1
    const tickNow = Math.max(Date.now(), minTickNow)
    const prevPhase = pagePttState.phase
    const prevArmed = pagePttState.armed
    const next = reducePtt(pagePttState, { type: "tick", now: tickNow })
    pagePttState = next.state
    armPagePttTick(pagePttState.awaitUntil)
    // Emit authoritative page timer transition so the sidepanel never runs a
    // competing speculative local hold timer under reverse IPC jitter (`R45-P1-05`).
    if (next.effect === "start" || (prevPhase === "await_double" && next.state.phase === "idle") || prevArmed !== next.state.armed) {
      try {
        chrome.runtime.sendMessage({
          type: "voice.ptt.page_chord",
          kind: "tick",
          editable: true,
          pageDocId,
          pageUrl: window.location.href,
          eventAt: tickNow,
          pageAuthoritative: true,
        })
      } catch {
        /* */
      }
    }
  }, wait)
}
// Immutable per-document instance ID so page-bound PTT insertion can verify
// that the originating tab has not navigated or reloaded (`R34-P0-03`).
const pageDocId = `doc-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
// Bind each page-originated PTT gesture to its originating editable DOM element so
// delayed transcription can NEVER overwrite a different input focused after release (`R43-P1-05`).
let pageGestureSeq = 0
const boundEditableTargets = new Map<string, Element>()
let activePageGestureId: string | null = null
let lastBoundEditableEl: Element | null = null
// Tracks an in-flight `stop_locked` that may be promoted by background to a fresh `"down"`
// if no extension view ever accepted/claimed the prior busy-rejected lock (`R56-P1-06`,
// `R56-P2-03`, `R57-P1-12`, `R57-P2-03`). Queues subsequent `up`/`down` events until the
// reply settles so page and view reducers NEVER diverge under delayed IPC replies!
type QueuedPostStopEvent =
  | { kind: "down"; eventAt: number; editable: boolean; activeEl: Element | null }
  | { kind: "up"; eventAt: number }
let pendingStopPromoteSeq = 0
let pendingStopPromoteTimer: ReturnType<typeof setTimeout> | null = null
let pendingStopPromote: {
  seq: number
  eventAt: number
  promoteGestureId: string
  activeEl: Element | null
  releasedAt: number | null
  releaseSent: boolean
  tickSentAt: number | null
  queued: QueuedPostStopEvent[]
  settled: boolean
} | null = null
function clearPendingStopPromoteTimer(): void {
  if (pendingStopPromoteTimer != null) {
    clearTimeout(pendingStopPromoteTimer)
    pendingStopPromoteTimer = null
  }
}
// Tracks whether this page has forwarded any PTT chord since the last confirmed
// focus-loss or sidepanel reset, so `blur` is STILL delivered if the panel entered
// `locked` after an earlier busy-rejected chord (`R46-P1-05`).
let pagePttHasSentGesture = false

function refreshPrefs(): void {
  try {
    chrome.storage.local.get(["dictationHotkeyEnabled", "dictationHotkeyChord"], (res) => {
      enabled = res.dictationHotkeyEnabled === true
      if (typeof res.dictationHotkeyChord === "string" && res.dictationHotkeyChord.trim()) {
        chordRaw = res.dictationHotkeyChord.trim()
      }
    })
  } catch {
    /* */
  }
}

refreshPrefs()
try {
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area !== "local") return
    if (changes.dictationHotkeyEnabled) enabled = changes.dictationHotkeyEnabled.newValue === true
    if (typeof changes.dictationHotkeyChord?.newValue === "string") {
      chordRaw = changes.dictationHotkeyChord.newValue.trim() || chordRaw
    }
  })
} catch {
  /* */
}

function emit(kind: "down" | "up", ev: KeyboardEvent): void {
  const chord = parseHotkeyChord(chordRaw)
  if (!enabled || !chord) return
  if (ev.repeat) return
  if (kind === "down" && ev.key === "Escape") {
    if (pagePttState.phase === "locked" || (suspendedPagePtt && suspendedPagePtt.state.phase === "locked")) {
      ev.preventDefault()
      ev.stopPropagation()
      pagePttHasSentGesture = true
      emitPageFocusLoss()
      return
    }
    // Even if the mirrored page reducer returned to `idle` after a delayed busy-reset
    // desync (`R52-P1-06`) or while awaiting a `stop_locked` promotion reply (`R60-F08`),
    // forward focus-loss settlement to any outstanding page-originated owner.
    if (pagePttHasSentGesture || suspendedPagePtt || pendingStopPromote) {
      pagePttHasSentGesture = true
      emitPageFocusLoss()
      return
    }
  }
  const sendPageChordMsg = (
    msgKind: "down" | "up" | "tick",
    at: number,
    gid: string | null,
  ) => {
    try {
      chrome.runtime.sendMessage({
        type: "voice.ptt.page_chord",
        kind: msgKind,
        editable: true,
        pageDocId,
        pageUrl: window.location.href,
        eventAt: at,
        pageAuthoritative: true,
        ...(gid ? { pageGestureId: gid } : {}),
      })
    } catch {
      /* */
    }
  }
  if (kind === "down") {
    if (!eventMatchesChord(ev, chord)) return
    const activeEl = document.activeElement
    const editable = isEditableTarget(activeEl as { tagName?: string; isContentEditable?: boolean } | null)
    const advanceOverdueTicks = (untilNow: number) => {
      // Holding arms inclusively at `awaitUntil` (`now >= awaitUntil`), whereas
      // `await_double` expires strictly after `awaitUntil` (`now > awaitUntil`).
      // Using the exact phase threshold prevents `tick@601` before `up@600` on exact
      // 300 ms nested presses (`R60-F10`).
      while (pagePttState.awaitUntil != null) {
        const threshold =
          pagePttState.phase === "holding"
            ? pagePttState.awaitUntil
            : pagePttState.awaitUntil + 1
        if (untilNow < threshold) break
        const tickAt = threshold
        const prevPhase = pagePttState.phase
        const prevArmed = pagePttState.armed
        const tNext = reducePtt(pagePttState, { type: "tick", now: tickAt })
        pagePttState = tNext.state
        if (
          tNext.effect === "start" ||
          (prevPhase === "await_double" && tNext.state.phase === "idle") ||
          prevArmed !== tNext.state.armed
        ) {
          sendPageChordMsg("tick", tickAt, activePageGestureId)
        }
      }
    }
    const replayQueuedEvents = (queued: QueuedPostStopEvent[]) => {
      for (let i = 0; i < queued.length; i += 1) {
        const q = queued[i]!
        advanceOverdueTicks(q.eventAt)
        if (q.kind === "down") {
          if (pagePttState.phase === "locked") {
            const nestedStopId = activePageGestureId
            clearPagePttTimer()
            pagePttState = initialPtt
            pagePttHasSentGesture = q.editable
            activePageGestureId = null
            sendStopLocked(
              nestedStopId,
              q.editable,
              q.activeEl,
              q.eventAt,
              queued.slice(i + 1),
            )
            return
          }
          if (!q.editable) continue
          if (
            q.activeEl &&
            (pagePttState.phase === "idle" || pagePttState.phase === "await_double")
          ) {
            pageGestureSeq += 1
            const gid = `g-${pageGestureSeq}`
            if (boundEditableTargets.size >= 16) {
              const oldest = boundEditableTargets.keys().next().value
              if (oldest) boundEditableTargets.delete(oldest)
            }
            boundEditableTargets.set(gid, q.activeEl)
            activePageGestureId = gid
            lastBoundEditableEl = q.activeEl
          }
          const next = reducePtt(pagePttState, { type: "down", now: q.eventAt })
          pagePttState = next.state
          pagePttHasSentGesture = true
          sendPageChordMsg("down", q.eventAt, activePageGestureId)
          armPagePttTick(pagePttState.awaitUntil)
        } else if (q.kind === "up") {
          if (pagePttState.phase === "idle") continue
          const next = reducePtt(pagePttState, { type: "up", now: q.eventAt })
          pagePttState = next.state
          sendPageChordMsg("up", q.eventAt, activePageGestureId)
          armPagePttTick(pagePttState.awaitUntil)
        }
      }
    }
    const sendStopLocked = (
      stopGestureId: string | null,
      allowPromoteToDown: boolean,
      stopActiveEl: Element | null = activeEl,
      stopEventAt: number = Date.now(),
      carryQueued: QueuedPostStopEvent[] = [],
    ) => {
      const eventAt = stopEventAt
      let promoteGestureId: string | undefined
      let promoteSeq = 0
      if (allowPromoteToDown && stopActiveEl) {
        pageGestureSeq += 1
        promoteGestureId = `g-${pageGestureSeq}`
        if (boundEditableTargets.size >= 16) {
          const oldest = boundEditableTargets.keys().next().value
          if (oldest) boundEditableTargets.delete(oldest)
        }
        boundEditableTargets.set(promoteGestureId, stopActiveEl)
        lastBoundEditableEl = stopActiveEl
        pendingStopPromoteSeq += 1
        promoteSeq = pendingStopPromoteSeq
        clearPendingStopPromoteTimer()
        pendingStopPromote = {
          seq: promoteSeq,
          eventAt,
          promoteGestureId,
          activeEl: stopActiveEl,
          releasedAt: null,
          releaseSent: false,
          tickSentAt: null,
          queued: [...carryQueued],
          settled: false,
        }
        // Arm a 300ms hold-threshold timer immediately while awaiting `convertedToDown`
        // so a promoted long press opens capture on time even if the IPC reply arrives
        // after physical release (`R57-P2-03`). If background did NOT promote, views are
        // idle and ignore the tick cleanly.
        const armedSeq = promoteSeq
        const armedUntil = eventAt + VOICE_PTT_ACCIDENTAL_MS
        const armedWait = Math.max(0, armedUntil - Date.now())
        pendingStopPromoteTimer = setTimeout(() => {
          pendingStopPromoteTimer = null
          if (
            !pendingStopPromote ||
            pendingStopPromote.seq !== armedSeq ||
            pendingStopPromote.settled ||
            pendingStopPromote.releasedAt != null ||
            pendingStopPromote.queued.length > 0
          ) {
            return
          }
          const tickAt = Math.max(Date.now(), armedUntil)
          pendingStopPromote.tickSentAt = tickAt
          sendPageChordMsg("tick", tickAt, pendingStopPromote.promoteGestureId)
        }, armedWait)
      } else {
        clearPendingStopPromoteTimer()
        pendingStopPromoteSeq += 1
        pendingStopPromote = null
      }
      const handleStopReply = (reply: any) => {
        if (!promoteSeq || !pendingStopPromote || pendingStopPromote.seq !== promoteSeq) return
        if (pendingStopPromote.settled) return
        clearPendingStopPromoteTimer()
        const meta = pendingStopPromote
        meta.settled = true
        pendingStopPromote = null
        if (reply?.convertedToDown === true) {
          // Background confirmed the prior lock was never owned by any view and promoted
          // this keydown to `"down"`:
          // - When `reply.freshStart === false` and background provides the exact prior
          //   short-tap release timestamp (`reply.priorTapUpAt`), reconstruct `await_double`
          //   with that exact timestamp so ONLY an unexpired double-tap window enters
          //   `locked` while an expired promotion enters `holding` in lockstep (`R58-P1-10`, `R59-P1-07`)!
          // - Otherwise start from `initialPtt`, replaying any overdue hold-arming `"tick"`
          //   and guaranteeing exactly-once `"up"` emission (`R57-P2-03`, `R58-P1-11`).
          activePageGestureId = meta.promoteGestureId
          pagePttHasSentGesture = true
          const baseState: PttState =
            reply.freshStart === false &&
            typeof reply.priorTapUpAt === "number" &&
            Number.isFinite(reply.priorTapUpAt)
              ? {
                  phase: "await_double",
                  downAt: null,
                  armed: false,
                  lastTapUpAt: reply.priorTapUpAt,
                  awaitUntil: reply.priorTapUpAt + VOICE_PTT_DOUBLE_TAP_MS,
                }
              : initialPtt
          const downNext = reducePtt(baseState, { type: "down", now: meta.eventAt })
          pagePttState = downNext.state
          if (meta.tickSentAt != null) {
            pagePttState = reducePtt(pagePttState, { type: "tick", now: meta.tickSentAt }).state
          }
          if (meta.releasedAt != null) {
            advanceOverdueTicks(meta.releasedAt)
            const upNext = reducePtt(pagePttState, { type: "up", now: meta.releasedAt })
            pagePttState = upNext.state
            if (!meta.releaseSent) {
              sendPageChordMsg("up", meta.releasedAt, activePageGestureId)
            }
          } else {
            // Advance overdue ticks only up to the first queued post-stop event (e.g. an
            // already-queued physical release in nested promotion) so queued releases settle
            // at their exact physical timestamp before current wall clock (`R59-P2-03`).
            const overdueUntil =
              meta.queued.length > 0 ? meta.queued[0]!.eventAt : Date.now()
            advanceOverdueTicks(overdueUntil)
          }
          armPagePttTick(pagePttState.awaitUntil)
        }
        // Replay any physical keydown/keyup events that arrived while `stop_locked` was
        // awaiting background's promotion reply so page and view state stay in lockstep!
        replayQueuedEvents(meta.queued)
      }
      try {
        const maybePromise = chrome.runtime.sendMessage(
          {
            type: "voice.ptt.page_chord",
            kind: "stop_locked",
            editable: allowPromoteToDown,
            pageDocId,
            pageUrl: window.location.href,
            eventAt,
            pageAuthoritative: true,
            ...(stopGestureId ? { pageGestureId: stopGestureId } : {}),
            ...(promoteGestureId ? { promoteGestureId } : {}),
          },
          handleStopReply,
        ) as unknown as Promise<unknown> | undefined
        if (maybePromise && typeof maybePromise.then === "function") {
          maybePromise.then(handleStopReply, () => handleStopReply(undefined))
        }
      } catch {
        handleStopReply(undefined)
      }
      // On a terminal non-editable stop (`!promoteSeq`), replay any remaining carried
      // queue immediately after dispatching `stop_locked` so nested non-editable stops
      // never discard subsequent queued editable gestures (`R58-P2-05`).
      if (!promoteSeq && carryQueued.length > 0) {
        replayQueuedEvents(carryQueued)
      }
    }
    // If an earlier `stop_locked` is still awaiting background's promotion reply, queue
    // this new physical `keydown` in FIFO order instead of discarding `pendingStopPromote`
    // so page and view reducers NEVER diverge (`R57-P1-12`).
    if (pendingStopPromote && !pendingStopPromote.settled) {
      ev.preventDefault()
      ev.stopPropagation()
      pendingStopPromote.queued.push({
        kind: "down",
        eventAt: Date.now(),
        editable,
        activeEl,
      })
      return
    }
    // Stopping an active OR suspended locked recording MUST be strictly terminal for
    // this physical keydown (sending ONE `stop_locked`, never emitting a second `down`
    // in the same event — `R55-P1-07`, `R56-P1-06`). If the prior lock was never
    // owned by any view (`R46-P1-05`), background explicitly promotes this
    // single event to `"down"` and replies `{ convertedToDown: true }` so the page
    // arms its authoritative hold timer (`R56-P2-03`, `R57-P2-03`).
    if (
      pagePttState.phase === "locked" ||
      (suspendedPagePtt && suspendedPagePtt.state.phase === "locked")
    ) {
      ev.preventDefault()
      ev.stopPropagation()
      const stopGestureId = activePageGestureId ?? suspendedPagePtt?.gestureId ?? null
      suspendedPagePtt = null
      clearPagePttTimer()
      pagePttState = initialPtt
      // Retain `pagePttHasSentGesture` when `editable` so if background promotes a
      // desynced unaccepted lock to a fresh `down` (`R52-P1-06`), Escape/blur STILL settles it!
      pagePttHasSentGesture = editable
      activePageGestureId = null
      sendStopLocked(stopGestureId, editable, activeEl)
      return
    }
    if (!editable) return
    // If a non-locked gesture is still suspended between busy-view `voice.ptt.reset` and
    // idle-view `voice.ptt.restore`, conservatively terminate it via `blur` BEFORE
    // processing the new `down` on an editable field (`R51-P1-05`, `R46-P1-05`).
    if (suspendedPagePtt) {
      pagePttHasSentGesture = true
      emitPageFocusLoss()
    }
    if (
      activeEl &&
      editable &&
      (pagePttState.phase === "idle" || pagePttState.phase === "await_double")
    ) {
      pageGestureSeq += 1
      const gid = `g-${pageGestureSeq}`
      if (boundEditableTargets.size >= 16) {
        const oldest = boundEditableTargets.keys().next().value
        if (oldest) boundEditableTargets.delete(oldest)
      }
      boundEditableTargets.set(gid, activeEl)
      activePageGestureId = gid
      lastBoundEditableEl = activeEl
    }
  } else if (!isPttReleaseEvent(ev, chord)) {
    // keyup: treat modifier release as up (same as sidepanel onKeyUp). Do not
    // require the editable still focused — the chord started on one.
    return
  } else if (pendingStopPromote && !pendingStopPromote.settled) {
    // Buffer keyup while awaiting `stop_locked` promotion reply so `"up"` is NEVER
    // forwarded before any overdue hold-arming `"tick"` (`R57-P2-03`) or dropped after
    // a real lock stop (`R57-P1-12`).
    ev.preventDefault()
    ev.stopPropagation()
    const releaseAt = Date.now()
    if (pendingStopPromote.queued.length === 0) {
      if (pendingStopPromote.releasedAt == null) {
        pendingStopPromote.releasedAt = releaseAt
      }
      // Once the pending promotion already emitted its authoritative hold-arming `"tick"`,
      // forward physical release immediately and mark `releaseSent` so capture stops on time
      // with exactly-once settlement even if the promotion reply is delayed (`R58-P1-11`).
      if (pendingStopPromote.tickSentAt != null && !pendingStopPromote.releaseSent) {
        pendingStopPromote.releaseSent = true
        sendPageChordMsg("up", releaseAt, pendingStopPromote.promoteGestureId)
      }
    } else {
      pendingStopPromote.queued.push({ kind: "up", eventAt: releaseAt })
    }
    return
  } else if (suspendedPagePtt && pagePttState.phase === "idle") {
    // Once a physical release was already recorded during suspension (e.g. Space up at
    // 180 ms), a subsequent modifier keyup (e.g. Shift up at 310 ms) MUST NOT reinterpret
    // the already-released short tap as an armed hold (`R56-P2-02`)!
    if (suspendedPagePtt.releasedAtWhileSuspended != null) {
      return
    }
    // Key released between busy reset and idle restore:
    // - If the suspended gesture was already an armed hold (`holding && armed`, or hold
    //   duration >= accidental threshold), immediately terminate it with its original
    //   gesture identity so a delayed accept/claim cannot start recording (`R55-P1-06`).
    // - For short taps (`holding && !armed`) and `locked` sessions, preserve the EXACT
    //   physical release timestamp for `voice.ptt.restore` (`R50-P1-05`, `R51-P1-04`).
    const releaseAt = Date.now()
    const suspendedState = suspendedPagePtt.state
    const armedHoldRelease =
      suspendedState.phase === "holding" &&
      (suspendedState.armed === true ||
        (suspendedState.downAt != null &&
          releaseAt - suspendedState.downAt >= VOICE_PTT_ACCIDENTAL_MS))
    if (armedHoldRelease) {
      ev.preventDefault()
      ev.stopPropagation()
      pagePttHasSentGesture = true
      emitPageFocusLoss()
      return
    }
    suspendedPagePtt.releasedAtWhileSuspended = releaseAt
    return
  }
  ev.preventDefault()
  ev.stopPropagation()
  // Capture ONE authoritative event timestamp so IPC delivery jitter can never
  // desynchronize page and sidepanel PTT reducers (`R43-P1-06`).
  const eventAt = Date.now()
  const next = reducePtt(pagePttState, { type: kind, now: eventAt })
  pagePttState = next.state
  armPagePttTick(pagePttState.awaitUntil)
  if (kind === "down") {
    pagePttHasSentGesture = true
  }
  try {
    chrome.runtime.sendMessage({
      type: "voice.ptt.page_chord",
      kind,
      editable: true,
      pageDocId,
      pageUrl: window.location.href,
      eventAt,
      pageAuthoritative: true,
      ...(activePageGestureId ? { pageGestureId: activePageGestureId } : {}),
    })
  } catch {
    /* */
  }
}

function emitPageFocusLoss(): void {
  // Immediately notify background whenever ANY page-originated gesture is active,
  // suspended, or awaiting `stop_locked` promotion (never defer cancellation locally
  // waiting on `voice.ptt.restore`, so a delayed accept/claim cannot start recording
  // after `window.blur`, `R54-P1-06`, `R60-F08`).
  if (
    pagePttState.phase === "idle" &&
    !pagePttHasSentGesture &&
    !suspendedPagePtt &&
    !pendingStopPromote
  ) {
    return
  }
  const blurGestureId =
    activePageGestureId ??
    pendingStopPromote?.promoteGestureId ??
    suspendedPagePtt?.gestureId ??
    null
  clearPendingStopPromoteTimer()
  pendingStopPromoteSeq += 1
  if (pendingStopPromote) {
    pendingStopPromote.settled = true
    pendingStopPromote.queued.length = 0
  }
  pendingStopPromote = null
  suspendedPagePtt = null
  clearPagePttTimer()
  pagePttState = initialPtt
  pagePttHasSentGesture = false
  activePageGestureId = null
  const eventAt = Date.now()
  try {
    chrome.runtime.sendMessage({
      type: "voice.ptt.page_chord",
      kind: "blur",
      editable: true,
      pageDocId,
      pageUrl: window.location.href,
      eventAt,
      pageAuthoritative: true,
      ...(blurGestureId ? { pageGestureId: blurGestureId } : {}),
    })
  } catch {
    /* */
  }
}

function stripFragment(raw: string): string {
  const idx = raw.indexOf("#")
  return idx >= 0 ? raw.slice(0, idx) : raw
}

function insertTextSynchronously(el: Element | null, text: string): boolean {
  if (!el) return false
  const tag = (el as HTMLElement).tagName?.toUpperCase()
  if (tag === "INPUT" || tag === "TEXTAREA") {
    const input = el as HTMLInputElement | HTMLTextAreaElement
    if (input.disabled || input.readOnly) return false
    const start = input.selectionStart ?? input.value.length
    const end = input.selectionEnd ?? start
    if (typeof input.setRangeText === "function") {
      input.setRangeText(text, start, end, "end")
    } else {
      input.value = input.value.slice(0, start) + text + input.value.slice(end)
    }
    input.dispatchEvent(new Event("input", { bubbles: true }))
    return true
  }
  const htmlEl = el as HTMLElement
  if (htmlEl.isContentEditable) {
    try {
      if (typeof document.execCommand === "function" && document.execCommand("insertText", false, text)) {
        return true
      }
    } catch {
      /* fall through to Range */
    }
    const sel = window.getSelection()
    if (sel && sel.rangeCount > 0 && htmlEl.contains(sel.anchorNode)) {
      const range = sel.getRangeAt(0)
      range.deleteContents()
      const node = document.createTextNode(text)
      range.insertNode(node)
      range.setStartAfter(node)
      range.collapse(true)
      sel.removeAllRanges()
      sel.addRange(range)
      htmlEl.dispatchEvent(new Event("input", { bubbles: true }))
      return true
    }
  }
  return false
}

try {
  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg?.type === "voice.ptt.reset") {
      // Correlate reset strictly to the exact rejected gesture generation so a delayed
      // reset from an earlier busy tap can NEVER clear a newer locked recording's blur
      // delivery (`R47-P1-05`). Snapshot complete reducer+timer state so a later cross-task
      // `voice.ptt.restore` from an idle view reconstructs timers, `locked`/Escape, and
      // any intervening focus loss (`R50-P1-05`).
      const docMatches = !msg.docId || msg.docId === pageDocId
      const gestureMatches =
        typeof msg.gestureId === "string" &&
        msg.gestureId.length > 0 &&
        msg.gestureId === activePageGestureId
      if (docMatches && gestureMatches) {
        if (pagePttState.phase !== "idle" || pagePttHasSentGesture) {
          suspendedPagePtt = {
            gestureId: activePageGestureId,
            state: pagePttState,
            timerDeadlineAt: pagePttTimerDeadlineAt,
            blurredWhileSuspended: false,
            releasedAtWhileSuspended: null,
          }
        }
        clearPagePttTimer()
        pagePttState = initialPtt
        pagePttHasSentGesture = false
      }
      sendResponse({ ok: true })
      return true
    }
    if (msg?.type === "voice.ptt.restore") {
      // If a busy sibling view sent `voice.ptt.reset` in an earlier extension message task
      // before an idle view accepted/claimed the same page gesture, reconstruct the complete
      // reducer state + remaining timer + Escape/blur delivery (or settle conservatively if
      // focus was lost / released / gesture state cannot be restored, `R49-P1-08`, `R50-P1-05`).
      const docMatches = !msg.docId || msg.docId === pageDocId
      const gestureMatches =
        !msg.gestureId ||
        (typeof msg.gestureId === "string" && msg.gestureId === activePageGestureId)
      if (docMatches && gestureMatches) {
        const snap =
          suspendedPagePtt && suspendedPagePtt.gestureId === activePageGestureId
            ? suspendedPagePtt
            : null
        suspendedPagePtt = null
        if (snap) {
          if (
            snap.blurredWhileSuspended ||
            document.hidden ||
            (typeof document.hasFocus === "function" && !document.hasFocus())
          ) {
            pagePttHasSentGesture = true
            emitPageFocusLoss()
          } else {
            pagePttState = snap.state
            pagePttHasSentGesture = true
            if (snap.releasedAtWhileSuspended != null) {
              // Replay `up` with the exact physical release timestamp captured during
              // suspension, then reconcile any expired deadline against the current clock
              // (`R51-P1-04`).
              const releaseAt = snap.releasedAtWhileSuspended
              const next = reducePtt(pagePttState, { type: "up", now: releaseAt })
              pagePttState = next.state
              try {
                chrome.runtime.sendMessage({
                  type: "voice.ptt.page_chord",
                  kind: "up",
                  editable: true,
                  pageDocId,
                  pageUrl: window.location.href,
                  eventAt: releaseAt,
                  pageAuthoritative: true,
                  ...(activePageGestureId ? { pageGestureId: activePageGestureId } : {}),
                })
              } catch {
                /* */
              }
              const now = Date.now()
              if (pagePttState.awaitUntil != null && now > pagePttState.awaitUntil) {
                const expired = reducePtt(pagePttState, { type: "tick", now })
                pagePttState = expired.state
                armPagePttTick(pagePttState.awaitUntil)
                try {
                  chrome.runtime.sendMessage({
                    type: "voice.ptt.page_chord",
                    kind: "tick",
                    editable: true,
                    pageDocId,
                    pageUrl: window.location.href,
                    eventAt: now,
                    pageAuthoritative: true,
                  })
                } catch {
                  /* */
                }
              } else {
                armPagePttTick(pagePttState.awaitUntil)
              }
            } else if (snap.timerDeadlineAt != null && pagePttState.awaitUntil != null) {
              armPagePttTick(snap.timerDeadlineAt)
            }
          }
        } else if (pagePttState.phase === "idle" && !pagePttHasSentGesture) {
          // Conservative settlement if original reducer snapshot is unavailable
          pagePttHasSentGesture = true
          if (document.hidden || (typeof document.hasFocus === "function" && !document.hasFocus())) {
            emitPageFocusLoss()
          }
        }
      }
      sendResponse({ ok: true })
      return true
    }
    if (msg?.type === "voice.ptt.verify_doc") {
      const editable = isEditableTarget(
        document.activeElement as { tagName?: string; isContentEditable?: boolean } | null,
      )
      sendResponse({
        ok: true,
        sameDoc: typeof msg.docId === "string" && msg.docId === pageDocId,
        url: window.location.href,
        editable,
      })
      return true
    }
    // Atomic single-turn document verification + insertion inside the originating
    // document instance — eliminates queue-wait TOCTOU (`R35-P0-03`).
    if (msg?.type === "voice.ptt.commit_text") {
      const sameDoc = typeof msg.docId === "string" && msg.docId === pageDocId
      const expectedUrl = typeof msg.expectedUrl === "string" ? stripFragment(msg.expectedUrl) : ""
      const liveUrl = stripFragment(window.location.href)
      if (!sameDoc || (expectedUrl && liveUrl !== expectedUrl)) {
        sendResponse({
          ok: false,
          sameDoc: false,
          url: window.location.href,
          error: "target_document_changed",
          targetChanged: true,
        })
        return true
      }
      const active = document.activeElement
      const requestedGestureId =
        typeof msg.gestureId === "string" && msg.gestureId.trim() ? msg.gestureId.trim() : null
      const boundTarget = requestedGestureId
        ? boundEditableTargets.get(requestedGestureId) ?? null
        : lastBoundEditableEl
      if (requestedGestureId) {
        boundEditableTargets.delete(requestedGestureId)
      }
      // Refuse commit if focus moved from the originating editable element to a different
      // input or detached element during transcription (`R43-P1-05`).
      if (
        (requestedGestureId && !boundTarget) ||
        (boundTarget && (active !== boundTarget || (boundTarget as { isConnected?: boolean }).isConnected === false))
      ) {
        sendResponse({
          ok: false,
          sameDoc: true,
          editable: false,
          url: window.location.href,
          error: "target_focus_changed",
          targetChanged: true,
        })
        return true
      }
      const editable = isEditableTarget(
        active as { tagName?: string; isContentEditable?: boolean } | null,
      )
      if (!editable) {
        sendResponse({
          ok: false,
          sameDoc: true,
          editable: false,
          url: window.location.href,
          error: "target_not_editable",
          targetChanged: true,
        })
        return true
      }
      const text = typeof msg.text === "string" ? msg.text : ""
      if (!text) {
        sendResponse({ ok: false, sameDoc: true, editable: true, error: "empty" })
        return true
      }
      const inserted = insertTextSynchronously(active, text)
      if (inserted) {
        sendResponse({ ok: true, sameDoc: true, editable: true, inserted: true, url: window.location.href })
      } else {
        sendResponse({
          ok: false,
          sameDoc: true,
          editable: true,
          unsupported: true,
          url: window.location.href,
          error: "TYPE_UNSUPPORTED_EDITOR",
        })
      }
      return true
    }
    return false
  })
} catch {
  /* */
}

function emitPageDeparture(): void {
  // On document departure (`pagehide` / `beforeunload`), NEVER defer blur inside
  // `suspendedPagePtt` and NEVER leave an in-flight `pendingStopPromote` timer/queue
  // alive (`R52-P1-07`, `R60-F08`): immediately invalidate all pending promotion state
  // and notify background with `departing: true` so a delayed reply or late claim can
  // NEVER restart recording after departure!
  if (
    pagePttState.phase === "idle" &&
    !pagePttHasSentGesture &&
    !suspendedPagePtt &&
    !pendingStopPromote
  ) {
    return
  }
  const depGestureId =
    activePageGestureId ??
    pendingStopPromote?.promoteGestureId ??
    suspendedPagePtt?.gestureId ??
    null
  clearPendingStopPromoteTimer()
  pendingStopPromoteSeq += 1
  if (pendingStopPromote) {
    pendingStopPromote.settled = true
    pendingStopPromote.queued.length = 0
  }
  pendingStopPromote = null
  suspendedPagePtt = null
  clearPagePttTimer()
  pagePttState = initialPtt
  pagePttHasSentGesture = false
  activePageGestureId = null
  const eventAt = Date.now()
  try {
    chrome.runtime.sendMessage({
      type: "voice.ptt.page_chord",
      kind: "blur",
      departing: true,
      editable: true,
      pageDocId,
      pageUrl: window.location.href,
      eventAt,
      pageAuthoritative: true,
      ...(depGestureId ? { pageGestureId: depGestureId } : {}),
    })
  } catch {
    /* */
  }
}

window.addEventListener("keydown", (e) => emit("down", e), true)
window.addEventListener("keyup", (e) => emit("up", e), true)
// Settle page-originated PTT holds if focus leaves Chrome or the document departs (`R40-P1-12`, `R52-P1-07`).
window.addEventListener("blur", emitPageFocusLoss)
window.addEventListener("pagehide", emitPageDeparture)
window.addEventListener("beforeunload", emitPageDeparture)
document.addEventListener("visibilitychange", () => {
  if (document.hidden) emitPageFocusLoss()
})
