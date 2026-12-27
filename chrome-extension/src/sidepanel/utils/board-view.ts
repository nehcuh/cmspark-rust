import { readMaterialCheck } from "./material-check"

// Both hosts can return null before a thread starts a task. A malformed
// snapshot must not silently turn into an empty, editable board.
type Fields = Record<string, unknown>
const object = (v: unknown): v is Fields =>
  v !== null && typeof v === "object" && !Array.isArray(v)
const text = (v: unknown) => typeof v === "string" ? v : ""
const names = (v: unknown) => Array.isArray(v) ? v.filter((s): s is string => typeof s === "string" && !!s) : []

function rows(value: unknown, key: string): Fields[] {
  if (value === undefined) return []
  if (!Array.isArray(value) || value.some(row => !object(row) || !text(row.id) || !text(row[key]))) {
    throw Error("任务板内容不完整，请刷新后重试。")
  }
  if (new Set(value.map(row => row.id)).size !== value.length) throw Error("任务板条目重复，请刷新后重试。")
  return value
}

export const awaitingCollectionLabel = "待读取结果"

export function readBoardView(raw: unknown) {
  if (raw === null) return null
  if (!object(raw) || !["open", "completed", "abandoned"].includes(text(raw.status))) {
    throw Error("暂时无法读取任务板，请刷新后重试。")
  }
  const intents = rows(raw.intents, "description")
  const closing = object(raw.completion) ? raw.completion : {}
  const evidence = new Set(names(closing.supporting_fact_ids))
  return {
    status: text(raw.status),
    materialCheck: readMaterialCheck(raw.material_check),
    goal: text(raw.goal),
    summary: text(closing.goal_summary),
    exception: closing.empty_complete === true ? text(closing.empty_complete_reason) : "",
    risks: names(closing.residual_risks),
    facts: rows(raw.facts, "claim").map(f => ({
      id: text(f.id), claim: text(f.claim), trust: text(f.trust), used: evidence.has(text(f.id)),
    })),
    tasks: intents.map(i => {
      const waiting = names(i.depends_on_intent_ids).flatMap(id => {
        const index = intents.findIndex(t => t.id === id)
        if (index < 0) return ["未找到的步骤"]
        return intents[index].status === "done" ? [] : [`第 ${index + 1} 步`]
      })
      const done = i.status === "done"
      const heartbeat = Date.parse(text(i.heartbeat_at))
      const checked = Number.isFinite(heartbeat)
        ? " · 上次核对 " + new Date(heartbeat).toLocaleTimeString("zh-CN", { hour12: false })
        : ""
      const label = done ? "已完成"
        : i.status === "abandoned" ? "已取消"
        : i.runtime_status === "running" && i.renewal_required === true ? "运行中，领取已过期，需重新核对" + checked
        : i.status === "claimed" ? "进行中" + checked
        : i.runtime_status === "awaiting_collection" ? awaitingCollectionLabel
        : i.next_action === "review_result" ? "待复核"
        : waiting.length ? "等待" + waiting.join("、")
        : i.runtime_status === "interrupted" ? "已中断"
        : i.next_action === "resolve_blocker_or_wait" ? "需要处理"
        : i.next_action === "spawn_worker_after_confirmation" ? "待确认启动" : "待处理"
      return { id: text(i.id), description: text(i.description), done, label,
        ready: !done && i.next_action === "spawn_worker_after_confirmation" && !waiting.length }
    }),
    hints: rows(raw.hints, "text").map(h => ({ id: text(h.id), text: text(h.text) })),
  }
}

export type BoardView = ReturnType<typeof readBoardView>
