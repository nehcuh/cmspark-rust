// One selected conversation, one authenticated connection. The host stores
// proposals and receipts. The panel never persists or resends their contents.
type Frame = Record<string, unknown>
export type Choice = "accept" | "dismiss"
export type Proposal = {
  proposal_id: string
  version: number
  reason: string
  subtasks: string[]
  private_material: true
  derived_suggestion: true
  source_taints: number
}
export type SuggestionView = {
  phase: "none" | "ready" | "deciding" | "checking" | "unknown" | "accepted" | "incompatible"
  proposal?: Proposal
  note?: string
}

const uuid = (s: unknown): s is string => typeof s === "string" &&
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(s)

function readPending(frame: Frame): Proposal | undefined {
  // Never substitute an edited, truncated, or unversioned list of steps.
  if (frame.status !== "pending" || !uuid(frame.proposal_id) ||
      typeof frame.version !== "number" || !Number.isSafeInteger(frame.version) || frame.version <= 0 ||
      typeof frame.reason !== "string" || !frame.reason.trim() || frame.reason.length > 300 ||
      !Array.isArray(frame.subtasks) || frame.subtasks.length < 2 || frame.subtasks.length > 5 ||
      !frame.subtasks.every((x: unknown) => typeof x === "string" && x.trim() && x.length <= 160) ||
      frame.private_material !== true || frame.derived_suggestion !== true ||
      typeof frame.source_taints !== "number" || !Number.isSafeInteger(frame.source_taints) || frame.source_taints < 0) return
  return {
    proposal_id: frame.proposal_id, version: frame.version,
    reason: frame.reason, subtasks: frame.subtasks,
    private_material: true, derived_suggestion: true, source_taints: frame.source_taints,
  }
}

export function observeSuggestion(
  threadId: string,
  forward: (frame: Frame, failed: () => void) => void,
  render: (view: SuggestionView) => void,
  accepted: () => void,
) {
  let view: SuggestionView = { phase: "none" }
  let current = ""
  let version = 0
  let settled = false
  let pending: { choice: Choice; requestId: string } | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  let disposed = false
  let inFlight = ""

  function show(next: SuggestionView) {
    clearTimeout(timer)
    inFlight = ""
    view = next
    render(view)
  }
  function send(frame: Frame & { id: string }, failed: () => void) {
    inFlight = frame.id
    const fail = () => {
      if (!disposed && inFlight === frame.id) failed()
    }
    timer = setTimeout(fail, 4000)
    try { forward(frame, fail) } catch { fail() }
  }
  function cannotRead() {
    show(view.proposal || pending || view.phase === "checking"
      ? { phase: "unknown", proposal: view.proposal }
      : { phase: "none" })
  }
  function refresh(note?: string) {
    if (disposed) return
    show(view.phase === "none" ? view : { phase: "checking", proposal: view.proposal, note })
    send({ type: "fleet.suggest.status", id: "fleet-read:" + crypto.randomUUID(), thread_id: threadId }, cannotRead)
  }
  function choose(proposal: Proposal, choice: Choice) {
    // The identity check also invalidates a click queued on a replaced card.
    if (disposed || view.phase !== "ready" || proposal !== view.proposal) return
    const requestId = pending?.choice === choice ? pending.requestId : crypto.randomUUID()
    pending = { choice, requestId }
    show({ phase: "deciding", proposal })
    send({
      type: "fleet.suggest.decide", id: "fleet-decide:" + requestId,
      thread_id: threadId, proposal_id: proposal.proposal_id, version: proposal.version,
      choice, request_id: requestId, user_gesture: true,
    }, () => refresh("桌面尚未接收，请重新选择。"))
  }
  function receive(msg: Frame) {
    if (disposed) return
    if (msg.type === "error" && inFlight && msg.id === inFlight) {
      if (view.phase === "deciding") {
        const note = msg.error === "BOARD_NOT_OWNED"
          ? "请先在原窗口交还任务板的编辑权。"
          : typeof msg.error === "string" && /[\u4e00-\u9fff]/.test(msg.error)
            ? msg.error : "未能接收，请检查当前任务和权限后重试。"
        refresh(note)
      } else cannotRead()
      return
    }
    if (msg.type === "thread.updated" && (msg.thread as Frame)?.id === threadId &&
        (view.phase === "accepted" || view.phase === "ready") &&
        ((msg.thread as Frame).fleet_after_run_id || (msg.thread as Frame).agent_role === "orchestrator")) {
      refresh()
      return
    }
    if (msg.thread_id !== threadId) return
    if (msg.type === "chat.done" && (view.phase === "accepted" || view.phase === "ready")) {
      refresh()
      return
    }
    if (msg.type === "chat.user" && view.phase === "ready") { refresh(); return }
    if (msg.type === "board.started" || msg.type === "board.stopped") {
      pending = undefined
      settled = true
      show({ phase: "none" })
      refresh()
      return
    }
    const snapshot = msg.type === "fleet.suggest.snapshot"
    if (snapshot && (!inFlight || msg.id !== inFlight || view.phase === "deciding")) return
    if (snapshot && msg.proposal === null) {
      pending = undefined
      settled = true
      show({ phase: "none" })
      return
    }
    const receipt = msg.type === "fleet.suggest.receipt"
    if (!snapshot && !receipt && msg.type !== "fleet.suggest") return
    const frame = (snapshot ? msg.proposal : msg) as Frame | undefined
    if (!frame || frame.thread_id !== threadId || !uuid(frame.proposal_id) ||
        typeof frame.version !== "number" || !Number.isSafeInteger(frame.version) || frame.version <= 0) {
      if (msg.type === "fleet.suggest" && !current) show({ phase: "incompatible" })
      return
    }
    const same = frame.version === version && frame.proposal_id === current
    if (frame.version < version || frame.version === version && !same || receipt && !same) return
    if (frame.status === "pending") {
      if (receipt || same && (settled || !snapshot)) return
      const proposal = readPending(frame)
      if (!proposal) { show({ phase: "incompatible" }); return }
      if (!same) pending = undefined
      current = frame.proposal_id
      version = frame.version
      settled = false
      show({ phase: "ready", proposal, note: same ? view.note : undefined })
      return
    }
    if (frame.status !== "accepted" && frame.status !== "dismissed" && frame.status !== "expired") return
    if (frame.status !== "expired" && !uuid(frame.request_id)) return
    if (frame.status === "accepted" && (typeof frame.plan_id !== "string" || !frame.plan_id)) return
    // Another panel can win. Verify its outcome with the host rather than
    // attributing its receipt to the request currently in flight here.
    if (receipt && pending && pending.requestId !== frame.request_id) { refresh(); return }
    if (receipt && settled) return
    current = frame.proposal_id
    version = frame.version
    settled = true
    pending = undefined
    if (frame.status === "accepted") {
      show({ phase: "accepted" })
      accepted()
    } else show({ phase: "none" })
  }
  function dispose() {
    disposed = true
    clearTimeout(timer)
  }
  return { refresh, choose, receive, dispose }
}
