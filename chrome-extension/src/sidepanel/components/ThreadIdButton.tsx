import { useEffect, useState } from "react"
import { copyTextToClipboard } from "../coding-handoff/task-package"
import { formatThreadIdBadge } from "../utils/thread-timeline"

export function ThreadIdButton({ id }: { id: string }) {
  const [receipt, setReceipt] = useState<{ ok: boolean } | null>(null)
  useEffect(() => {
    if (!receipt) return
    const timer = setTimeout(() => setReceipt(null), 1600)
    return () => clearTimeout(timer)
  }, [receipt])
  const badge = formatThreadIdBadge(id)
  if (!badge) return null
  const label = `复制完整对话 ID ${id}`
  return (
    <button type="button" className="cm-thread-id" title={label} aria-label={label}
      data-copied={receipt?.ok}
      onClick={async event => {
        event.stopPropagation()
        setReceipt({ ok: await copyTextToClipboard(id) })
      }}>
      <span aria-live="polite">{receipt ? (receipt.ok ? "已复制" : "复制失败") : badge}</span>
    </button>
  )
}
