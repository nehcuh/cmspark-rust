import { useRef, useState, type CSSProperties, type MouseEvent } from "react"
import { browserReviewLabel } from "../../shared/browser-inline-review"
import { useAgentStore } from "../store/agentStore"
import type { SecurityConfirmationRequest } from "../types"
import { tokens } from "../ui/tokens"

const button: CSSProperties = {
  padding:"5px 10px", borderRadius:tokens.radiusSm, font:"inherit", fontWeight:600,
  background:tokens.bgMuted, color:tokens.text, border:"none", cursor:"pointer",
}

/** One explicit decision for one displayed action. Leave focus with the user
 * and wait for the host's resolution before advancing to the next request. */
export function BrowserInlineReview({ request }: { request:SecurityConfirmationRequest }) {
  const { state } = useAgentStore()
  const sent = useRef(false)
  const [status, setStatus] = useState<"ready" | "waiting" | "failed">("ready")
  const label = browserReviewLabel(request)
  if (!label) return null
  const owner = state.threads.find(t => t.id === request.thread_id)?.alias || request.thread_id
  const count = state.pendingSecurityConfirmations.length
  function decide(event:MouseEvent<HTMLButtonElement>, decision:"approve" | "deny" | "stop") {
    if (!event.isTrusted || event.detail > 1 || sent.current) return
    sent.current = true
    setStatus("waiting")
    chrome.runtime.sendMessage({
      type:"security.confirmation.response", user_gesture:true,
      confirmation_id:request.confirmation_id, nonce_response:request.nonce_challenge,
      approved:decision === "approve", stop_thread:decision === "stop",
      stop_thread_id:decision === "stop" ? request.thread_id : undefined,
    }, response => {
      if (chrome.runtime.lastError || response?.ok !== true) {
        sent.current = false
        setStatus("failed")
      }
    })
  }
  const waiting = status === "waiting"
  return <section role="region" aria-label="确认浏览器操作" data-minimal-confirm=""
    data-testid="browser-inline-review" data-tool={request.tool_name}
    style={{color:tokens.text, background:tokens.bgElevated, padding:"9px 12px", fontFamily:tokens.font,
      fontSize:12, lineHeight:1.5, overflowWrap:"anywhere", flexShrink:0}}>
    <div style={{display:"flex", alignItems:"baseline", gap:8, flexWrap:"wrap"}}>
      <strong style={{fontSize:13}}>{label}</strong>
      {count > 1 && <span style={{color:tokens.textMuted}}>共 {count} 项待确认</span>}
    </div>
    <div style={{maxHeight:"24vh", overflowY:"auto", whiteSpace:"pre-wrap", margin:"4px 0 8px"}}>
      <div style={{color:tokens.textSecondary}}>对话 · <bdi>{owner}</bdi></div>
      <div>接收方 · <bdi>{request.browser_receiver}</bdi></div>
      {request.display_url && !request.full_preview?.includes(request.display_url) &&
        <div>网址 · <bdi>{request.display_url}</bdi></div>}
      <div style={{unicodeBidi:"plaintext"}}>{request.full_preview}</div>
    </div>
    {status === "failed" && <div role="alert" style={{color:tokens.danger}}>操作未送达，请核对连接和待确认项。</div>}
    <div style={{display:"flex", alignItems:"center", gap:6, flexWrap:"wrap"}}>
      <button type="button" disabled={waiting} data-testid="browser-inline-stop" onClick={e=>decide(e,"stop")}
        style={{...button, color:tokens.danger, background:"transparent", marginRight:"auto"}}>停止任务</button>
      <button type="button" disabled={waiting} data-testid="browser-inline-deny" onClick={e=>decide(e,"deny")}
        style={button}>拒绝</button>
      <button type="button" disabled={waiting} data-testid="browser-inline-approve" onClick={e=>decide(e,"approve")}
        style={{...button, background:tokens.actionPrimary, color:tokens.actionInk}}>{waiting ? "等待回执…" : "允许一次"}</button>
    </div>
  </section>
}
