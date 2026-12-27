// The compact band and expanded list share the same worker labels and stop scope.
import { useEffect, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import type { FleetWorkerView } from "../types"
import { fleetStripShouldShow, fleetStripShouldPoll } from "./focus-band-priority"
import { useScopedRunBusy } from "../hooks/use-scoped-run-busy"
import { FleetStopButton, FleetWorkerList } from "./FleetWorkerList"
import { summarizeWorkers } from "../utils/fleet-progress"
import { openMaterialPanel } from "./MaterialCheckCard"

export function FleetStrip({ focusBand = false }: { focusBand?: boolean } = {}) {
  const { state, dispatch } = useAgentStore()
  const [expanded, setExpanded] = useState(false)
  const { scopedWorkers, scope, workerCount, lockCount, openIntents, worstStatus, llmActive } = useScopedRunBusy()
  const workers = scopedWorkers as FleetWorkerView[]
  const shouldPoll = fleetStripShouldPoll({ worstStatus, lockCount, openIntents, llmActive })
  useEffect(() => {
    const tick = () => chrome.runtime.sendMessage({ type: "fleet.status" })
    tick()
    if (!shouldPoll) return
    const id = setInterval(tick, 4000)
    return () => clearInterval(id)
  }, [shouldPoll])

  const visible = fleetStripShouldShow({
    workerCount,
    lockCount,
    openIntents,
    worstStatus,
    expanded: !focusBand && expanded,
    showPausedOnly: !focusBand && expanded,
  })
  if (!visible) return null

  const summary = summarizeWorkers(workers, openIntents, lockCount)
  const boardOnly = openIntents > 0 && workerCount === 0
  const pending = state.pendingSecurityConfirmations.length
  return (
    <div style={{ background: tokens.bgElevated, borderTop: focusBand ? undefined : `1px solid ${tokens.border}` }}>
      <div style={styles.strip}>
        <button
          type="button"
          style={styles.mainBtn}
          title={`${boardOnly ? "查看任务板" : "查看子任务"} · ${summary}`}
          aria-expanded={boardOnly ? undefined : focusBand ? state.fleetListOpen : expanded}
          onClick={() => boardOnly ? openMaterialPanel("board") : focusBand
            ? dispatch({ type: "SET_FLEET_LIST_OPEN", open: true })
            : setExpanded(value => !value)}
        >
          <strong>{boardOnly ? "任务板" : "子任务"}</strong> · {summary}
        </button>
        {!boardOnly && openIntents > 0 && <button type="button" style={styles.link} onClick={() => openMaterialPanel("board")}>任务板</button>}
        <FleetStopButton scope={scope} workers={workers} />
        <button
          type="button"
          style={styles.link}
          onClick={() => chrome.runtime.sendMessage({ type: "cockpit.open" })}
          title="查看待确认的操作"
        >
          确认台{!focusBand && pending > 0 ? `（${pending}）` : ""}
        </button>
      </div>
      {!focusBand && expanded && (
        <div style={styles.panel}>
          <FleetWorkerList inline onClose={() => setExpanded(false)} />
        </div>
      )}
    </div>
  )
}

const styles: Record<string, React.CSSProperties> = {
  strip: {
    display: "flex",
    alignItems: "center",
    gap: 6,
    padding: "4px 8px",
    minHeight: 28,
  },
  mainBtn: {
    flex: 1,
    minWidth: 0,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
    border: "none",
    background: "transparent",
    cursor: "pointer",
    color: tokens.text,
    textAlign: "left",
    padding: "2px 0",
    fontSize: 12,
  },
  link: {
    flexShrink: 0,
    border: "none",
    background: "transparent",
    color: tokens.accent,
    cursor: "pointer",
    fontSize: 12,
    padding: "2px 4px",
  },
  panel: {
    maxHeight: 220,
    overflow: "auto",
    borderTop: `1px solid ${tokens.border}`,
  },
}
