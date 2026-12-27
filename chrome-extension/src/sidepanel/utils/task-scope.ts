import type { Thread } from "../types"

// Bind the user's visible selection to this task, not whoever owns the thread
// when delivery resumes. The first task also works with an older host.
export function taskScope(state: { activeThreadId: string | null; threads?: Thread[] }) {
  const previous = state.threads?.find(t => t.id === state.activeThreadId)?.fleet_after_run_id
  return previous ? { fleet_after_run_id: previous } : {}
}

export function taskSelection(state: { activeThreadId: string | null; threads?: Thread[] }) {
  return { type: "thread.update", threadId: state.activeThreadId, require_connected: true, ...taskScope(state) }
}
