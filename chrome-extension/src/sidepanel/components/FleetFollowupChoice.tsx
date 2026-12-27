import { useState } from "react"
import type { FleetWorkerView } from "../types"
import { tokens } from "../ui/tokens"

type Action = "claim" | "wait" | "summarize" | "merge" | "dismiss" | "reread" | "stop"
type Followup = NonNullable<FleetWorkerView["followup"]>

// A receipt records a terminal event, including interruptions. It is not an
// indication of successful collection or acceptance by the parent.
function excerptSummary(receipts: NonNullable<Followup["receipts"]>) {
  const interrupted = receipts.filter(r => r.state === "interrupted").length
  const readable = receipts.filter(r => r.state === "complete" && r.excerpt?.trim()).length
  const unavailable = receipts.length - interrupted - readable
  return [
    readable && `${readable} 份可读`,
    interrupted && `${interrupted} 项中断`,
    unavailable && `${unavailable} 项需查看原文`,
    readable > 0 && "需复核",
  ].filter(Boolean).join("，")
}

export async function sendFleetChoice(frame: { thread_id: string; offer_id: string; action: Action | "verify_external_effect"; worker_id?: string; selection_revision?: number }) {
  try {
    const reply = await chrome.runtime.sendMessage({ type: "fleet.followup.choose", user_gesture: true, ...frame })
    if (reply?.ok !== true) throw new Error(reply?.error || "选项未发送，请重试。")
  } catch (error) {
    window.dispatchEvent(new CustomEvent("cmspark:toast", {
      detail: error instanceof Error ? error.message : "选项未发送，请重试。",
    }))
  }
}

export function FleetFollowupChoice({ threadId, followup, selectionRevision }: { threadId: string; followup: Followup; selectionRevision?: number }) {
  const [sending, setSending] = useState(false)
  const { phase, offer_id, pending } = followup
  const receipts = followup.receipts
  if (phase === "stopped" && !receipts?.length) return null
  const local = selectionRevision !== undefined
  const text = {
    claim: followup.readonly ? "另一窗口正在处理这组子任务。" : "接手此任务板后可查看子任务摘录并决定是否合并。",
    choose: local ? (pending ? `还有 ${pending} 项待完成。可先查看已返回的摘录。` : "子任务已结束，点击查看结果摘录。") : pending ? `仍有 ${pending} 个子任务待回收。请选择报告生成时机。` : "子任务已结束，可以生成报告。",
    wait: pending ? `正在等待 ${pending} 个子任务。` : "正在汇总已收回的结果。",
    report: "正在生成报告。",
    stopped: "已停止跟踪。保留上次报告。",
    ready: local ? "暂无子任务摘录。" : "子任务报告已整理。",
    merge: "收到晚到的子任务结果。是否合并到报告？",
    tracking: followup.deferred ? `有 ${followup.deferred} 份结果暂未合并，可随时继续。` : `仍在跟踪 ${pending} 个子任务。有新结果时会在这里提醒。`,
  }[phase]
  const actions: Array<[Action, string]> = []
  if (phase === "claim" && !followup.readonly) actions.push(["claim", "接手任务板"])
  if (phase === "tracking" && followup.deferred) actions.push(["merge", "合并暂存结果"])
  if (phase === "choose") actions.push(["wait", pending ? "继续等待" : local ? "查看结果摘录" : "生成总结报告"])
  if ((phase === "choose" || phase === "wait") && pending) actions.push(["summarize", local ? "查看现有摘录" : "先生成阶段报告"])
  if (phase === "merge") actions.push(["merge", "合并到报告"], ["dismiss", "暂不合并"])

  if (followup.control_id && followup.retryable_reads) actions.push(["reread", "重新读取待核对报告"])
  if (followup.control_id) actions.push(["stop", "停止跟踪"])

  const choose = async (action: Action) => {
    const token = action === "stop" || action === "reread" ? followup.control_id : offer_id
    if (!token || sending) return
    setSending(true)
    try {
      await sendFleetChoice({ thread_id: threadId, offer_id: token, action, ...(local ? { selection_revision: selectionRevision } : {}) })
    } finally { setSending(false) }
  }

  return (
    <div style={{ padding: "8px 10px", border: `1px solid ${tokens.border}`, borderRadius: 8 }}>
      <div role="status">
        {phase !== "ready" || !receipts?.length ? text : null}
        {!!receipts?.length && <div>{excerptSummary(receipts)}</div>}
      </div>
      {!!receipts?.length && <details style={{ marginTop: 6 }}>
        <summary style={{ cursor: "pointer", fontWeight: 500 }}>
          查看各项结果
        </summary>
        {receipts.some(r => r.state === "complete") &&
          <p style={{ margin: "6px 0", fontSize: 12 }}>摘录仅供预览。进入子任务可查看原文，请在主对话中复核。</p>}
        {receipts.map(item => <div key={item.worker_id} style={{ padding: "8px 0", borderTop: `1px solid ${tokens.border}`, overflowWrap: "anywhere" }}>
          <strong>{item.label}</strong>
          <div style={{ whiteSpace: "pre-wrap", marginTop: 4 }}>
            {item.state === "interrupted" ? "任务已中断，未取得完整结果。" : (item.excerpt || "请打开子任务查看原文。")}
            {item.truncated && item.excerpt ? "…" : ""}
          </div>
        </div>)}
      </details>}
      {followup.readonly && actions.length > 0 && <div style={{ fontSize: 12, marginTop: 6 }}>等待主对话空闲后，在有编辑权的侧栏选择。</div>}
      {actions.length > 0 && !followup.readonly && (
        <div style={{ display: "flex", flexWrap: "wrap", gap: 6, marginTop: 6 }}>
          {actions.map(([action, label]) => (
            <button key={action} type="button" disabled={sending || (!offer_id && action !== "stop" && action !== "reread")} onClick={() => void choose(action)}>
              {label}
            </button>
          ))}
        </div>
      )}
    </div>
  )
}
