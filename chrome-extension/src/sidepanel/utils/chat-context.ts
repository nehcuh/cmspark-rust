import { useMemo, useSyncExternalStore } from "react"

export interface ChatContextOptions {
  automatic_knowledge?: boolean
  include_page?: boolean
  knowledge_ids?: string[]
  skill_ids?: string[]
}

// Attach the task to each pending object, not the mutable conversation.
// A file read can finish after the user has already moved to another task.
// A WeakMap leaves both the wire format and the lifetime of the objects alone.
export function draftSources() {
  const owner = new WeakMap<object, string | null>()
  return {
    select(items: object[], afterRun: string | null) {
      for (const item of items) owner.set(item, afterRun)
    },
    needsReview(items: object[], afterRun: string | null) {
      return items.some(item => (owner.get(item) ?? null) !== afterRun)
    },
  }
}

const prefix = "cmspark.chat-context."
const changeEvent = "cmspark:chat-context-changed"
export const maxContextSources = 32

function subscribe(callback: () => void) {
  window.addEventListener("storage", callback)
  window.addEventListener(changeEvent, callback)
  return () => {
    window.removeEventListener("storage", callback)
    window.removeEventListener(changeEvent, callback)
  }
}

// Keep restrictive preferences across tasks. Never carry the user's earlier
// document or skill choices into a new task in the same conversation.
export function contextForRun(value: string | null, afterRun?: string | null): ChatContextOptions | undefined {
  if (!value) return
  try {
    const { fleet_after_run_id: owner, ...options } = JSON.parse(value)
    if ((owner ?? null) === (afterRun ?? null)) return options
    const restricted: ChatContextOptions = {}
    if (options.automatic_knowledge === false) restricted.automatic_knowledge = false
    if (options.include_page === false) restricted.include_page = false
    if (Array.isArray(options.skill_ids) && !options.skill_ids.length) restricted.skill_ids = []
    return Object.keys(restricted).length ? restricted : undefined
  } catch { return }
}

export function useChatContext(threadId: string | null, afterRun?: string | null): ChatContextOptions | undefined {
  const value = useSyncExternalStore(subscribe, () => {
    try { return threadId ? localStorage.getItem(prefix + threadId) : null } catch { return null }
  })
  return useMemo(() => contextForRun(value, afterRun), [value, afterRun])
}

export function saveChatContext(threadId: string, options: ChatContextOptions, afterRun?: string | null) {
  const value = {
    ...(options.automatic_knowledge === false ? { automatic_knowledge: false } : {}),
    ...(options.include_page === false ? { include_page: false } : {}),
    ...(options.knowledge_ids?.length ? { knowledge_ids: options.knowledge_ids } : {}),
    ...(options.skill_ids ? { skill_ids: options.skill_ids } : {}),
  }
  if (Object.keys(value).length) localStorage.setItem(prefix + threadId, JSON.stringify({ ...value, ...(afterRun && { fleet_after_run_id: afterRun }) }))
  else localStorage.removeItem(prefix + threadId)
  window.dispatchEvent(new Event(changeEvent))
}
