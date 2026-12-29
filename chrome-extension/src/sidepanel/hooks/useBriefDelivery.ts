import { useEffect, useRef, useState } from "react"
import {
  canRevise, emptyBrief, readBriefPlan, readBriefRetry, readBriefStart, readBriefState, readRevisionPlan,
  readRevisionStart, splitCalls, validateBrief, validateRevision, type Brief, type Plan, type Revision, type Run,
} from "../utils/brief-delivery"

const disconnected = "尚未收到桌面回执，请刷新核对。未自动重发。"
const errors: Record<string, string> = {
  BOARD_NOT_OWNED: "请在有编辑权的原对话侧栏操作。",
  BOARD_CHANGED: "材料或任务已变化，请刷新后核对。",
  MODEL_UNAVAILABLE: "请在桌面设置中连接本机模型。",
  local_required: "请在桌面设置中选择本机模型。",
  storage_error: "无法读写交付记录，请检查桌面存储后刷新。",
}
type Action = "status" | "preview" | "start" | "stop" | "retry" | "split" | "clear" | "reviewChange" | "applyChange" | "cancel" | "hide"
type Transition = { thread_id: string; run_id: string; next_id: string | null }

// Preserve only a draft for the same document in a known continuation.
// A new preview is necessary even if another item alone changed.
export function retainedRevision(before?: Run | null, next?: Run | null, edit?: Revision, transition?: Transition): Revision | undefined {
  if (!before || !next || !edit || edit.text === null) return
  const { index, text } = edit
  if (before.run_id !== next.run_id && (transition?.run_id !== before.run_id || transition.next_id !== next.run_id)) return
  const a = before.brief, b = next.brief
  if (!before.versions || before.versions[index] !== next.versions?.[index] ||
      before.receiver !== next.receiver || a.mode !== b.mode || a.review !== b.review || a.goal !== b.goal ||
      !b.docs[index] || next.items[index].status === "withdrawn" ||
      JSON.stringify(a.docs[index]) !== JSON.stringify(b.docs[index])) return
  return { index, text }
}

// Each instance belongs to one selected thread on one connection. A status
// poll never blocks Stop and cannot roll a later action back when it returns.
export function useBriefDelivery(thread: string) {
  const [expanded, setExpanded] = useState(false)
  const [draft, setDraft] = useState(emptyBrief)
  const [edited, setEdited] = useState(false)
  const [preview, setPreview] = useState<Plan>()
  const [revision, setRevision] = useState<Revision>()
  const [run, setRun] = useState<Run | null>()
  const [busy, setBusy] = useState<Action>()
  const [error, setError] = useState("")
  const [uncertain, setUncertain] = useState(false)
  const generation = useRef(0)
  const flight = useRef<Action>()
  const transition = useRef<Transition>()
  const accepted = useRef<string>()
  useEffect(() => () => { generation.current++ }, [])

  function edit(next: Brief) {
    if (flight.current || run) return
    setPreview(undefined)
    if (next !== draft) setEdited(true)
    setDraft(next)
    setError("")
  }

  function revise(index: number, text: string) {
    if (flight.current || uncertain || !run || revision?.plan || !canRevise(run, index)) return
    setRevision({ index, text })
    setError("")
  }

  async function send(action: Action, selection?: number | number[], poll = false): Promise<void> {
    if (flight.current && (flight.current !== "status" || action === "status")) return
    if (action !== "status" && uncertain) return
    const fields: Record<string, unknown> = {}
    const indices = action === "split" && Array.isArray(selection) ? selection : undefined
    const change = action === "reviewChange" && typeof selection === "number" ? { index: selection, text: null } : revision
    if (action === "reviewChange" || action === "applyChange") {
      if (!run || !change) return
      const invalid = validateRevision(run, change)
      if (invalid) { setError(invalid); return }
      fields.run_id = run.run_id
      fields.index = change.index
      fields.text = change.text
      if (action === "applyChange") {
        if (!revision?.plan || revision.plan.run_id !== run.run_id) return
        fields.token = revision.plan.token
      }
    } else if (action === "cancel" || action === "hide") {
      const token = revision?.plan?.token ?? (preview?.cancelable ? preview.token : undefined)
      setRevision(action === "hide" ? retainedRevision(run, run, revision) : undefined)
      setPreview(undefined)
      setError("")
      if (!token) return
      fields.token = token
    } else if (action === "preview" || action === "start") {
      if (run !== null) return
      const invalid = validateBrief(draft)
      if (invalid) { setError(invalid); return }
      fields.brief = draft
      if (action === "start") {
        if (!preview) return
        fields.token = preview.token
      }
    } else if (action !== "status") {
      if (!run) return
      fields.run_id = run.run_id
      if (action === "stop" && selection !== undefined) {
        if (typeof selection !== "number") return
        fields.index = selection
      }
      if (action === "split") {
        if (!indices || !splitCalls(run, indices)) return
        fields.indices = indices
      }
    }
    const owner = ++generation.current
    flight.current = action
    if (!poll) { setBusy(action); setError("") }
    try {
      const verb = action === "reviewChange" ? "preview" : action === "applyChange" ? "start" : action === "hide" ? "cancel" : action
      const reply = await chrome.runtime.sendMessage({ type: "brief." + verb, thread_id: thread, user_gesture: true, ...fields })
        .catch(() => null)
      if (generation.current !== owner) return
      if (!reply) throw Error(disconnected)
      if (typeof reply.error === "string") throw Error(Object.hasOwn(errors, reply.error) ? errors[reply.error] : reply.error || disconnected)
      if (action === "preview") {
        setPreview(readBriefPlan(reply, draft))
        return
      }
      if (action === "reviewChange" && run && change) {
        setRevision({ ...change, plan: readRevisionPlan(reply, run, change) })
        return
      }
      const expected = run && (action === "stop" || poll) ? run : undefined
      const next = action === "start" ? readBriefStart(reply, draft, preview)
        : run && action === "applyChange" && revision ? readRevisionStart(reply, run, revision)
        : run && (action === "retry" || action === "split")
        ? readBriefRetry(reply, run, indices)
        : readBriefState(reply, expected)
      if (action === "clear" && next !== null) throw Error(disconnected)
      if (transition.current?.run_id === next?.run_id && next) throw Error(disconnected)
      accepted.current = next?.run_id
      setPreview(undefined)
      setRevision(action === "status" || action === "hide" || action === "stop"
        ? retainedRevision(run, next, revision, transition.current) : undefined)
      transition.current = undefined
      setRun(next)
      setUncertain(false)
      if (next) {
        const docs = next.brief.docs.filter((_, i) => next.items[i].status !== "withdrawn")
        setDraft(docs.length ? { ...next.brief, docs } : emptyBrief())
        setEdited(false)
      } else if (run && action !== "clear") {
        setDraft(emptyBrief())
      }
    } catch (cause) {
      if (generation.current !== owner) return
      const reason = cause instanceof Error ? cause.message : disconnected
      setError(reason)
      setPreview(undefined)
      if (action !== "preview") {
        setRevision(action === "cancel" || action === "applyChange" ? undefined : retainedRevision(run, run, revision))
        setUncertain(true)
      }
      if (action === "reviewChange" && revision) {
        // A failed preview has not dispatched work. Check ownership and the
        // current source before showing the draft again. Never retry preview.
        flight.current = undefined
        await send("status")
        if (generation.current === owner + 1) setError(reason)
      }
    } finally {
      if (generation.current === owner) {
        flight.current = undefined
        setBusy(undefined)
      }
    }
  }

  const polling = expanded && !uncertain && run?.running
  // Keep a single listener per thread. It must see the most recent keystroke
  // even when the panel was already open before editing began.
  const refresh = useRef<(notice: Transition) => void>()
  refresh.current = notice => {
    if (!run || notice?.thread_id !== thread || notice.run_id !== run.run_id || accepted.current !== run.run_id ||
        (notice.next_id !== null && typeof notice.next_id !== "string") || notice.next_id === run.run_id) return
    // The initiating panel validates its own direct reply, including on clear.
    if (flight.current && ["applyChange", "clear", "retry", "split"].includes(flight.current)) return
    generation.current++
    flight.current = undefined
    transition.current = notice
    setBusy(undefined)
    setPreview(undefined)
    setRevision(retainedRevision(run, run, revision))
    setDraft(emptyBrief())
    setUncertain(true)
    if (expanded) void send("status")
  }
  useEffect(() => {
    const channel = new BroadcastChannel("brief-status-" + thread)
    channel.onmessage = e => refresh.current?.(e.data)
    return () => channel.close()
  }, [thread])
  useEffect(() => {
    if (!polling) return
    const timer = setInterval(() => {
      if (accepted.current === run?.run_id && !transition.current) void send("status", undefined, true)
    }, 1000)
    return () => clearInterval(timer)
  }, [polling, run?.run_id, thread])

  function toggle() {
    if (expanded && revision?.plan) void send("hide")
    if (!expanded && !preview) {
      // Keep old results out of the DOM until the desktop confirms them.
      if (run) setUncertain(true)
      void send("status")
    }
    setExpanded(value => !value)
  }
  return { expanded, toggle, draft, edit, edited, preview, revision: run?.running || uncertain ? undefined : revision,
    revise, run, busy, error, uncertain, send }
}
