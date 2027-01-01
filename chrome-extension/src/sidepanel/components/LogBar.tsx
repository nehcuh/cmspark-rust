import { useRef, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import { usePairingRecovery } from "./PairingCode"
import { ConnectionDiagnostics } from "./ConnectionDiagnostics"

// Keep the settings drawer and all its unsaved inputs mounted while reading logs.
export function SettingsLogs() {
  const trigger = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState(false)
  return <>
    <button type="button" className="cm-settings-text-link" ref={trigger}
      aria-expanded={open} aria-controls={open ? "cm-settings-logs" : undefined}
      onClick={() => setOpen(!open)}>{open ? "收起侧栏日志" : "查看侧栏日志"}</button>
    {open && <LogBar inSettings onClose={() => {
      setOpen(false)
      trigger.current?.focus()
    }} />}
  </>
}

export function LogBar({ onClose, inSettings = false }: { onClose: () => void; inSettings?: boolean }) {
  const { state } = useAgentStore()
  const { status } = usePairingRecovery(!inSettings, false, state.connectionState)
  const logs = state.logs.slice(-5)
  return (
    <div role="region" aria-label="侧栏日志" id={inSettings ? "cm-settings-logs" : undefined} style={logStyles.container}>
      <button type="button" aria-label="关闭日志" autoFocus={inSettings} onClick={onClose} style={logStyles.closeBtn}>✕</button>
      <div style={{ marginRight: 24, fontFamily: tokens.font, fontSize: 12, color: tokens.textSecondary }}>
        {logs.length ? "本次侧栏最近的日志" : "本次侧栏暂无日志。"}
      </div>
      {logs.map((l, i) => (
        <div key={i} style={logStyles.line}>
          <span style={{...logStyles.level, color: l.level === "error" ? tokens.danger : l.level === "warn" ? tokens.warning : tokens.textMuted}}>{l.level.toUpperCase().padEnd(5)}</span>
          <span style={logStyles.source}>{l.source.padEnd(14)}</span>
          <span style={logStyles.event}>{l.event}</span>
        </div>
      ))}
      {!inSettings && <ConnectionDiagnostics connection={state.connectionState} paired={status?.paired} />}
    </div>
  )
}

const logStyles: Record<string, React.CSSProperties> = {
  container: {
    position: "relative" as const,
    borderTop: `1px solid ${tokens.border}`,
    padding: "4px 8px",
    maxHeight: 120,
    overflowY: "auto",
    background: tokens.bgMuted,
    fontFamily: tokens.fontMono,
    fontSize: 10,
  },
  line: { display: "flex", gap: 8, padding: "1px 0", whiteSpace: "nowrap" },
  level: { width: 40, flexShrink: 0 },
  source: {
    width: 120,
    color: tokens.textSecondary,
    flexShrink: 0,
    overflow: "hidden",
    textOverflow: "ellipsis",
  },
  event: { flex: 1, overflow: "hidden", textOverflow: "ellipsis" },
  closeBtn: {
    position: "absolute" as const,
    right: 4,
    top: 2,
    background: "none",
    border: "none",
    fontSize: 12,
    cursor: "pointer",
    color: tokens.textMuted,
  },
}
