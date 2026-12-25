// #258 PTT dual-mode (hold + double-tap lock + accidental discard). Pure.
// Accidental <300ms must be silent: start/sfx/capsule only after the hold arms.

export const VOICE_PTT_ACCIDENTAL_MS = 300
export const VOICE_PTT_DOUBLE_TAP_MS = 300

export type PttPhase = "idle" | "holding" | "await_double" | "locked"

export type PttState = {
  phase: PttPhase
  downAt: number | null
  awaitUntil: number | null
  /** Capture/sfx/capsule allowed. False while still inside the accidental window. */
  armed: boolean
  /** Timestamp of the most recent short-tap release, preserved across `await_double` timer expiry so late-delivered double-tap `down` events still lock accurately (`R45-P1-05`). Cleared on `blur`/`esc`/new hold. */
  lastTapUpAt?: number | null
}

export type PttEvent =
  | { type: "down"; now: number }
  | { type: "up"; now: number }
  | { type: "esc"; now: number }
  | { type: "tick"; now: number }
  | { type: "blur"; now: number }
  | { type: "stop_locked"; now: number }

/** start/lock begin capture; commit ends + transcribes; discard aborts with zero UX. */
export type PttEffect = "none" | "start" | "commit" | "discard" | "lock"

export const initialPtt: PttState = {
  phase: "idle",
  downAt: null,
  awaitUntil: null,
  armed: false,
  lastTapUpAt: null,
}

export function reducePtt(state: PttState, ev: PttEvent): { state: PttState; effect: PttEffect } {
  switch (ev.type) {
    case "down": {
      if (state.phase === "locked") {
        return { state: initialPtt, effect: "commit" }
      }
      const inDoubleTapWindow =
        (state.phase === "await_double" && state.awaitUntil != null && ev.now <= state.awaitUntil) ||
        (state.phase === "idle" &&
          state.lastTapUpAt != null &&
          ev.now >= state.lastTapUpAt &&
          ev.now <= state.lastTapUpAt + VOICE_PTT_DOUBLE_TAP_MS)
      if (inDoubleTapWindow) {
        return {
          state: { phase: "locked", downAt: ev.now, awaitUntil: null, armed: true, lastTapUpAt: null },
          effect: "lock",
        }
      }
      if (state.phase === "holding") {
        return { state, effect: "none" }
      }
      // Do NOT start capture yet — wait until the accidental window elapses (tick).
      return {
        state: {
          phase: "holding",
          downAt: ev.now,
          awaitUntil: ev.now + VOICE_PTT_ACCIDENTAL_MS,
          armed: false,
          lastTapUpAt: null,
        },
        effect: "none",
      }
    }
    case "up": {
      if (state.phase === "locked") return { state, effect: "none" }
      if (state.phase !== "holding" || state.downAt == null) {
        return { state, effect: "none" }
      }
      // Evaluate the authoritative physical hold duration (`ev.now - state.downAt`)
      // rather than trusting `state.armed` alone:
      // - If `Up@40` arrived after a speculative `Tick@301` (reverse IPC jitter),
      //   `40 - 0 < 300` MUST discard (aborting any speculative capture) and enter
      //   `await_double` (`R45-P1-05`).
      // - If `Down@0` + `Up@330` arrived consecutively before `Tick@300`, `330 - 0 >= 300`
      //   MUST settle `idle` (NEVER `await_double`, `R44-P1-05`).
      const pressDuration = ev.now - state.downAt
      if (pressDuration < VOICE_PTT_ACCIDENTAL_MS) {
        return {
          state: {
            phase: "await_double",
            downAt: null,
            awaitUntil: ev.now + VOICE_PTT_DOUBLE_TAP_MS,
            armed: false,
            lastTapUpAt: ev.now,
          },
          effect: "discard",
        }
      }
      return { state: initialPtt, effect: state.armed ? "commit" : "discard" }
    }
    case "esc": {
      if (state.phase === "locked") return { state: initialPtt, effect: "commit" }
      if (state.phase === "holding") return { state: initialPtt, effect: "discard" }
      return { state: initialPtt, effect: "none" }
    }
    case "tick": {
      if (
        state.phase === "holding" &&
        !state.armed &&
        state.awaitUntil != null &&
        ev.now >= state.awaitUntil
      ) {
        return {
          state: { ...state, armed: true, awaitUntil: null },
          effect: "start",
        }
      }
      if (state.phase === "await_double" && state.awaitUntil != null && ev.now > state.awaitUntil) {
        return {
          state: { ...initialPtt, lastTapUpAt: state.lastTapUpAt ?? null },
          effect: "none",
        }
      }
      return { state, effect: "none" }
    }
    case "blur": {
      if (state.phase === "locked") return { state: initialPtt, effect: "commit" }
      if (state.phase === "holding") {
        return state.armed
          ? { state: initialPtt, effect: "commit" }
          : { state: initialPtt, effect: "discard" }
      }
      if (state.phase === "await_double") return { state: initialPtt, effect: "none" }
      return { state, effect: "none" }
    }
    case "stop_locked": {
      // Terminating a locked gesture MUST clear matching gesture state (`await_double`,
      // `holding`, or `idle` retaining `lastTapUpAt`) in EVERY participating view while
      // ONLY the `locked` recording owner commits capture (`R55-P1-07`, `R56-P1-07`).
      if (state.phase === "locked") return { state: initialPtt, effect: "commit" }
      if (state.phase === "holding") {
        return { state: initialPtt, effect: state.armed ? "commit" : "discard" }
      }
      return { state: initialPtt, effect: "none" }
    }
    default:
      return { state, effect: "none" }
  }
}
