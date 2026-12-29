import { useEffect, useRef, useState } from "react"
import {
  emptyBrief, readBriefPlan, readBriefRetry, readBriefStart, readBriefState, splitCalls, validateBrief, type Brief, type Plan, type Run,
} from "../utils/brief-delivery"

const disconnected = "尚未收到桌面回执，请刷新核对。未自动重发。"
const errors: Record<string, string> = {
  BOARD_NOT_OWNED: "请在有编辑权的原对话侧栏操作。",
  BOARD_CHANGED: "材料或任务已变化，请刷新后核对。",
  MODEL_UNAVAILABLE: "请在桌面设置中连接本机模型。",
  local_required: "请在桌面设置中选择本机模型。",
  storage_error: "无法读写交付记录，请检查桌面存储后刷新。",
}
type Action = "status" | "preview" | "start" | "stop" | "retry" | "split" | "clear"

// Each instance belongs to one selected thread on one connection. A status
// poll never blocks Stop and cannot roll a later action back when it returns.
export function useBriefDelivery(thread: string) {
  const [expanded, setExpanded] = useState(false)
  const [draft, setDraft] = useState(emptyBrief)
  const [edited, setEdited] = useState(false)
  const [preview, setPreview] = useState<Plan>()
  const [run, setRun] = useState<Run | null>()
  const [busy, setBusy] = useState<Action>()
  const [error, setError] = useState("")
  const [uncertain, setUncertain] = useState(false)
  const generation = useRef(0)
  const flight = useRef<Action>()
  useEffect(() => () => { generation.current++ }, [])

  function edit(next: Brief) {
    if (flight.current || run) return
    setPreview(undefined)
    if (next !== draft) setEdited(true)
    setDraft(next)
    setError("")
  }

  async function send(action: Action, selection?: number | number[], poll = false) {
    if (flight.current && (flight.current !== "status" || action !== "stop")) return
    if (action !== "status" && uncertain) return
    const fields: Record<string, unknown> = {}
    const indices = action === "split" && Array.isArray(selection) ? selection : undefined
    if (action === "preview" || action === "start") {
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
      const reply = await chrome.runtime.sendMessage({ type: "brief." + action, thread_id: thread, user_gesture: true, ...fields })
        .catch(() => null)
      if (generation.current !== owner) return
      if (!reply) throw Error(disconnected)
      if (typeof reply.error === "string") throw Error(Object.hasOwn(errors, reply.error) ? errors[reply.error] : reply.error || disconnected)
      if (action === "preview") {
        setPreview(readBriefPlan(reply, draft))
        return
      }
      const expected = run && (action === "stop" || poll) ? run : undefined
      const next = action === "start" ? readBriefStart(reply, draft, preview)
        : run && (action === "retry" || action === "split")
        ? readBriefRetry(reply, run, indices)
        : readBriefState(reply, expected)
      if (action === "clear" && next !== null) throw Error(disconnected)
      setPreview(undefined)
      setRun(next)
      setUncertain(false)
      if (next) {
        setDraft(next.brief)
        setEdited(false)
      }
    } catch (cause) {
      if (generation.current !== owner) return
      setError(cause instanceof Error ? cause.message : disconnected)
      setPreview(undefined)
      if (action !== "preview") setUncertain(true)
    } finally {
      if (generation.current === owner) {
        flight.current = undefined
        setBusy(undefined)
      }
    }
  }

  const polling = expanded && !uncertain && run?.running
  useEffect(() => {
    if (!polling) return
    const timer = setInterval(() => void send("status", undefined, true), 1000)
    return () => clearInterval(timer)
  }, [polling, run?.run_id, thread])

  function toggle() {
    if (!expanded && !preview) void send("status")
    setExpanded(value => !value)
  }
  return { expanded, toggle, draft, edit, edited, preview, run, busy, error, uncertain, send }
}
