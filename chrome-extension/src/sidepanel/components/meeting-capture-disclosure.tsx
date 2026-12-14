import type { CSSProperties, ReactNode } from "react"
import { tokens } from "../ui/tokens"

const noticeStyle: CSSProperties = {
  margin: 0,
  flexBasis: "100%",
  fontSize: 12,
  lineHeight: 1.45,
  color: tokens.textSecondary,
}

/** Privacy acknowledgement, then the lines that must stay visible once recording can start. */
export function MeetingPrivacyGate(props: {
  acked: boolean
  onAck: () => void
  buttonStyle: CSSProperties
  detailsOpen?: boolean
  children: ReactNode
}) {
  if (props.acked) return null
  return (
    <div style={{ border: `1px solid ${tokens.border}`, borderRadius: 8, padding: 10, fontSize: 11, lineHeight: 1.45, color: tokens.textSecondary }}>
      <details open={props.detailsOpen || undefined}>
        <summary>会议隐私说明 · 转写保存在本机，生成纪要时向所选模型发送文字</summary>
        {props.children}
      </details>
      <button type="button" onClick={props.onAck} style={props.buttonStyle}>我已了解</button>
    </div>
  )
}

export function MeetingCaptureNotices(props: {
  outbound: string
  retention: string
  startDisabled: boolean
  startLabel: string
  startTitle?: string
  startStyle: CSSProperties
  blocker: string
  onStart: () => void
}) {
  return (
    <div style={{ flexBasis: "100%", display: "flex", flexWrap: "wrap", alignItems: "center", gap: "7px 12px" }}>
      <p data-testid="meeting-outbound-notice" style={noticeStyle}>{props.outbound}</p>
      <p data-testid="meeting-retention-notice" style={noticeStyle}>{props.retention}</p>
      {props.blocker ? <span className="meeting-start-blocker">{props.blocker}</span> : null}
      <div className="meeting-action-buttons">
        <button
          type="button"
          data-testid="meeting-start-capture"
          disabled={props.startDisabled}
          title={props.startTitle}
          onClick={props.onStart}
          style={props.startStyle}
        >
          {props.startLabel}
        </button>
      </div>
    </div>
  )
}

export function MeetingEndedLine(props: { text: string | null }) {
  if (!props.text) return null
  return (
    <p role="status" data-testid="meeting-ended-retention" style={noticeStyle}>{props.text}</p>
  )
}

export function MeetingSendConfirm(props: {
  label: string
  copy: string
  confirmLabel: string
  confirmStyle: CSSProperties
  cancelStyle: CSSProperties
  sectionStyle?: CSSProperties
  onConfirm: () => void
  onCancel: () => void
}) {
  return (
    <section aria-label={props.label} style={props.sectionStyle}>
      <p style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>{props.copy}</p>
      <button type="button" style={props.confirmStyle} onClick={props.onConfirm}>{props.confirmLabel}</button>
      {" "}
      <button type="button" style={props.cancelStyle} onClick={props.onCancel}>取消</button>
    </section>
  )
}
