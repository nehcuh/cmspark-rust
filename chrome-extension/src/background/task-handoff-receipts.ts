type Pending = {
  thread: string
  settle: (accepted: boolean) => void
}

/** A socket write is not confirmation that the desktop accepted chat.create.
 * Retain only the request identity and connection guard, never the page pin
 * or message. A timeout is inconclusive and must not cause a resend. */
export class TaskHandoffReceipts {
  private pending = new Map<string, Pending>()

  constructor(private readonly timeoutMs = 8000) {}

  async send(frame: Record<string, unknown>, current: () => boolean, write: (frame: object) => boolean) {
    const { clientMessageId: id, thread_id: thread } = frame
    if (frame.type !== "chat.create" || frame.browser_handoff !== true ||
        typeof id !== "string" || !id || frame.id !== id || this.pending.has(id) ||
        typeof thread !== "string" || !thread || !current()) return false
    return new Promise<boolean>(resolve => {
      const request: Pending = {
        thread,
        settle: accepted => {
          if (this.pending.get(id) !== request) return
          this.pending.delete(id)
          clearTimeout(timer)
          resolve(accepted && current())
        },
      }
      const timer = setTimeout(() => request.settle(false), this.timeoutMs)
      this.pending.set(id, request)
      try {
        if (!write(frame)) request.settle(false)
      } catch { request.settle(false) }
    })
  }

  receive(msg: Record<string, unknown>) {
    const accepted = msg.type === "chat.user"
    if (!accepted && !(msg.type === "chat.error" && msg.request_type === "chat.create")) return
    const id = accepted ? msg.client_message_id : msg.request_id
    if (typeof id !== "string") return
    const request = this.pending.get(id)
    if (!request || request.thread !== msg.thread_id) return
    if (accepted && (typeof msg.message_id !== "string" || !msg.message_id)) return
    request.settle(accepted)
  }

  cancel(thread?: string) {
    for (const request of this.pending.values()) {
      if (thread === undefined || request.thread === thread) request.settle(false)
    }
  }
}
