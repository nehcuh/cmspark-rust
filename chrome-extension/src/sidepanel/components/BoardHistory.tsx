import { tokens } from "../ui/tokens"
import type { PastTask } from "../utils/board-runs"

function endedAt(value?: string) {
  if (!value || !Number.isFinite(Date.parse(value))) return ""
  return new Date(value).toLocaleString("zh-CN", { year: "numeric", month: "numeric", day: "numeric",
    hour: "2-digit", minute: "2-digit", hour12: false })
}

export function BoardHistory({ items, disabled, view }: {
  items: PastTask[]
  disabled: boolean
  view: (runId: string) => void
}) {
  if (!items.length) return null
  return <details style={{ marginTop: 6 }}>
    <summary style={{ cursor: "pointer", color: tokens.accentText }}>历史任务（{items.length}）</summary>
    {items.map((item, index) => {
      const time = endedAt(item.endedAt)
      return <button key={item.runId} type="button" data-testid="board-history-item" disabled={disabled}
        onClick={() => view(item.runId)}
        style={{ width: "100%", padding: "8px 10px", marginTop: 4, textAlign: "left", font: "inherit",
          color: tokens.text, background: tokens.bgMuted, border: 0, borderRadius: 8, cursor: disabled ? "default" : "pointer" }}>
        <span style={{ display: "block", color: tokens.textSecondary }}>
          第 {items.length - index} 项 · {item.status === "completed" ? "已完成" : "已停止"}{time && " · " + time}
        </span>
        <bdi style={{ display: "-webkit-box", WebkitBoxOrient: "vertical", WebkitLineClamp: 2, overflow: "hidden" }}>
          {item.goal || "查看任务详情"}
        </bdi>
      </button>
    })}
  </details>
}
