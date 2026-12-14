const SELECT_ID_PREFIX = "thread-select:"

/** Thread ids are `[A-Za-z0-9_-]`, so the first colon ends the thread and the rest is the attempt. */
export function historySelectThreadId(id: string): string | null {
  if (!id.startsWith(SELECT_ID_PREFIX)) return null
  const rest = id.slice(SELECT_ID_PREFIX.length)
  const split = rest.indexOf(":")
  const threadId = (split === -1 ? rest : rest.slice(0, split)).trim()
  return threadId || null
}

/**
 * One selection attempt. A later select of the same thread must not reuse this id.
 * Every entry mints through this function: the fallback must stay unique per call
 * on its own, because a host without crypto.randomUUID keeps no entry state.
 */
export function threadHistoryRequestId(threadId: string, nonce?: string): string {
  const suffix = nonce ?? (globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`)
  return `${SELECT_ID_PREFIX}${threadId}:${suffix}`
}

/** The service worker also talks to Companion versions that only echo the request id. */
export function threadHistoryRequest(threadId: string, requestId?: string) {
  const id = requestId && historySelectThreadId(requestId) === threadId
    ? requestId
    : SELECT_ID_PREFIX + threadId
  return { type: "thread.select" as const, thread_id: threadId, id }
}

export function threadHistoryFailure(
  message: { type?: unknown; id?: unknown; request_type?: unknown; family?: unknown; thread_id?: unknown; error?: unknown; error_code?: unknown },
): { threadId: string; retryable: boolean; uncorrelated?: true; recovery?: string } | null {
  const text = typeof message.error === "string" ? message.error : ""
  const missing = /^Thread not found: (.+)$/i.exec(text)
  const code = typeof message.error_code === "string" ? message.error_code : ""
  const historyRead = /^THREAD_HISTORY_(MISSING|UNREADABLE|CORRUPT)$/.test(code)
  const retryable = historyRead ? false : !!missing
  const recovery = historyRead && text ? text : undefined
  const detail = recovery ? { recovery } : {}
  if (message.request_type === "thread.select" && typeof message.thread_id === "string" && message.thread_id) {
    return { threadId: message.thread_id, retryable, ...detail }
  }
  if (typeof message.id === "string") {
    const threadId = historySelectThreadId(message.id)
    return threadId ? { threadId, retryable, ...detail } : null
  }

  // Older reads and mutations can return the same untagged text. The reducer
  // can use the named owner only when its current history is still loading.
  if (missing && !message.id && !message.request_type && !message.family) {
    return { threadId: missing[1]!, retryable: true, uncorrelated: true }
  }
  return null
}
