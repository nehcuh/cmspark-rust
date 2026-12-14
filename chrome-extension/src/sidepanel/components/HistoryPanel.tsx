import { useEffect, useMemo, useState } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import type { FailureEvent, OperationRecord } from "../types"
import {
  DEFAULT_HISTORY_FILTERS,
  attemptErrorLabel,
  attemptErrorTextLabel,
  attributionLabel,
  eventForOperation,
  eventsQuery,
  filterEvents,
  evidenceLines,
  failureClassLabel,
  filterOperations,
  isLegacyOperation,
  operationsQuery,
  operationErrorCodeLabel,
  operationResultLabel,
  operationErrorTextLabel,
  operationEvidenceLines,
  outcomeLabel,
  readBanner,
  stageLabel,
  terminalLabel,
  type HistoryFilters,
} from "./history-panel-model"
import {
  exportFailureText,
  exportText,
  isExportFailure,
  rangeExportFailureText,
  rangeExportText,
  requestHistoryExport,
  requestHistoryRangeExport,
  type HistoryExportFormat,
  type HistoryExportResult,
  type HistoryRangeExportResult,
} from "./history-export-channel"

/**
 * #944 操作历史面板：筛选、展开、错误分类与证据边界、单事件导出。
 *
 * 面板自己发查询（带筛选），所以宿主不再替它发 history.query——避免两条请求的回执互相覆盖。
 * 读取失败与「没有记录」必须可分辨；旧库行没有关联列，标出来而不是猜归属。
 */
export function HistoryPanel() {
  const { state, dispatch } = useAgentStore()
  const activeThreadId = state.activeThreadId
  const [filters, setFilters] = useState<HistoryFilters>(DEFAULT_HISTORY_FILTERS)
  const [expandedEvents, setExpandedEvents] = useState<Record<string, boolean>>({})
  const [expandedOps, setExpandedOps] = useState<Record<number, boolean>>({})
  const [exporting, setExporting] = useState<{ eventId: string; format: HistoryExportFormat } | null>(null)
  const [exportResult, setExportResult] = useState<{ eventId: string; result: HistoryExportResult; copied?: string } | null>(null)
  const [rangeExporting, setRangeExporting] = useState<HistoryExportFormat | null>(null)
  const [rangeResult, setRangeResult] = useState<{ result: HistoryRangeExportResult; copied?: string } | null>(null)
  const [respondingConfirmId, setRespondingConfirmId] = useState<string | null>(null)
  // 导出确认（tool_name = history.export）没有 thread_id，聊天流里的确认卡按线程过滤，
  // 面板打开时没有任何可见表面——用户点导出只会等到 45 秒后端超时。这里就地给出可信表面。
  const pendingExportConfirm = (state.pendingSecurityConfirmations ?? []).find(
    request => request.tool_name === "history.export" && !request.cockpit_only,
  )

  const request = (next: HistoryFilters) => {
    dispatch({ type: "SET_HISTORY_READ", section: "operations", read: { status: "loading" } })
    dispatch({ type: "SET_HISTORY_READ", section: "events", read: { status: "loading" } })
    chrome.runtime.sendMessage({ type: "history.query", ...operationsQuery(next, activeThreadId) })
    chrome.runtime.sendMessage({ type: "history.failure_events", format: "json", ...eventsQuery(next, activeThreadId) })
  }

  useEffect(() => { request(DEFAULT_HISTORY_FILTERS) }, [])

  // 「当前线程」范围随线程切换刷新。
  useEffect(() => { if (filters.threadId) request(filters) }, [activeThreadId])

  const apply = (next: HistoryFilters) => {
    setFilters(next)
    request(next)
  }

  const operations = useMemo(() => filterOperations(state.operations ?? [], filters), [state.operations, filters])
  const events = useMemo(() => filterEvents(state.failureEvents ?? [], filters), [state.failureEvents, filters])
  const operationsBanner = readBanner(state.historyRead.operations)
  const eventsBanner = readBanner(state.historyRead.events)

  const exportEvent = async (eventId: string, format: HistoryExportFormat) => {
    setExporting({ eventId, format })
    setExportResult(null)
    const pending = requestHistoryExport(eventId, format)
    chrome.runtime.sendMessage({ type: "history.failure_events", event_id: eventId, format, limit: 1 })
    const result = await pending
    setExporting(null)
    setExportResult({ eventId, result })
  }

  const exportRange = async (format: HistoryExportFormat) => {
    setRangeExporting(format)
    setRangeResult(null)
    const pending = requestHistoryRangeExport(format)
    chrome.runtime.sendMessage({ type: "history.export", format, ...operationsQuery(filters, activeThreadId) })
    const result = await pending
    setRangeExporting(null)
    setRangeResult({ result })
  }

  const copyExport = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text)
      setExportResult(current => current ? { ...current, copied: "已复制" } : current)
    } catch {
      setExportResult(current => current ? { ...current, copied: "复制失败，请手动选择文本" } : current)
    }
  }

  const respondExportConfirm = (approved: boolean) => {
    if (!pendingExportConfirm) return
    const id = pendingExportConfirm.confirmation_id
    if (respondingConfirmId === id) return
    // 不乐观移除：等 companion 的 security.confirmation.resolved；本地只挡重复提交。
    setRespondingConfirmId(id)
    chrome.runtime.sendMessage({
      type: "security.confirmation.response",
      confirmation_id: id,
      approved,
      stop_thread: false,
      add_to_whitelist: [],
    }, () => {
      if (chrome.runtime.lastError) setRespondingConfirmId(null)
    })
  }

  useEffect(() => {
    if (!pendingExportConfirm) setRespondingConfirmId(null)
  }, [pendingExportConfirm?.confirmation_id])

  const copyRange = async (text: string) => {
    try {
      await navigator.clipboard.writeText(text)
      setRangeResult(current => current ? { ...current, copied: "已复制" } : current)
    } catch {
      setRangeResult(current => current ? { ...current, copied: "复制失败，请手动选择文本" } : current)
    }
  }

  const groups = useMemo(() => {
    const byThread: Record<string, OperationRecord[]> = {}
    for (const op of operations) (byThread[op.thread_id] ??= []).push(op)
    return byThread
  }, [operations])

  return (
    <div style={styles.panelContent}>
      <div style={styles.filterBar}>
        <label style={styles.filterItem}>
          线程
          <select
            aria-label="线程范围"
            value={filters.threadId ? "current" : "all"}
            onChange={event => apply({ ...filters, threadId: event.target.value === "current" ? activeThreadId : null })}
            style={styles.control}
          >
            <option value="all">全部</option>
            <option value="current">当前线程</option>
          </select>
        </label>
        <label style={styles.filterItem}>
          工具
          <input
            aria-label="工具名筛选"
            value={filters.tool}
            placeholder="子串"
            onChange={event => setFilters({ ...filters, tool: event.target.value })}
            onKeyDown={event => { if (event.key === "Enter") apply(filters) }}
            style={styles.control}
          />
        </label>
        <label style={styles.filterItem}>
          起
          <input
            aria-label="起始时间"
            type="datetime-local"
            value={filters.from}
            onChange={event => apply({ ...filters, from: event.target.value })}
            style={styles.control}
          />
        </label>
        <label style={styles.filterItem}>
          止
          <input
            aria-label="结束时间"
            type="datetime-local"
            value={filters.to}
            onChange={event => apply({ ...filters, to: event.target.value })}
            style={styles.control}
          />
        </label>
        <label style={styles.filterItem}>
          <input
            aria-label="仅失败"
            type="checkbox"
            checked={filters.failedOnly}
            onChange={event => apply({ ...filters, failedOnly: event.target.checked })}
          />
          仅失败
        </label>
        <label style={styles.filterItem}>
          连续次数 ≥
          <select
            aria-label="最小连续次数"
            value={String(filters.minAttempts)}
            onChange={event => apply({ ...filters, minAttempts: Number(event.target.value) })}
            style={styles.control}
          >
            <option value="1">1</option>
            <option value="2">2</option>
            <option value="3">3</option>
            <option value="5">5</option>
          </select>
        </label>
        <button type="button" style={styles.button} onClick={() => apply(filters)}>应用筛选</button>
      </div>

      <div style={styles.exportBar}>
        <button type="button" style={styles.button} disabled={!!rangeExporting} onClick={() => exportRange("json")}>
          {rangeExporting === "json" ? "导出中…" : "导出时间范围 JSON"}
        </button>
        <button type="button" style={styles.button} disabled={!!rangeExporting} onClick={() => exportRange("markdown")}>
          {rangeExporting === "markdown" ? "导出中…" : "导出时间范围 Markdown"}
        </button>
      </div>
      {pendingExportConfirm && (
        <div style={styles.confirmBox} role="group" aria-label="导出确认">
          <div style={styles.confirmText}>
            {pendingExportConfirm.code_preview?.startsWith("导出") ? pendingExportConfirm.code_preview
              : "请确认导出诊断记录。导出内容包含工具、结果和关联编号，已排除参数、返回内容和错误原文。"}
          </div>
          <div style={styles.exportBar}>
            <button
              type="button"
              style={styles.button}
              disabled={respondingConfirmId === pendingExportConfirm.confirmation_id}
              onClick={() => respondExportConfirm(true)}
            >
              允许本次导出
            </button>
            <button
              type="button"
              style={styles.button}
              disabled={respondingConfirmId === pendingExportConfirm.confirmation_id}
              onClick={() => respondExportConfirm(false)}
            >
              拒绝
            </button>
          </div>
        </div>
      )}
      {rangeResult && (
        <div style={styles.exportBox}>
          {rangeResult.result.ok ? (
            <>
              <div style={styles.muted}>
                {rangeResult.result.format === "markdown" ? "Markdown" : "JSON"} · schema_version {rangeResult.result.schema_version} · {rangeResult.result.data.length} 行
              </div>
              <div style={styles.muted}>
                证据边界：不含 params / result / 错误原文；错误只留指纹；保留 {rangeResult.result.evidence.retention_days} 天
              </div>
              <pre style={styles.pre}>{rangeExportText(rangeResult.result)}</pre>
              <button type="button" style={styles.button} onClick={() => copyRange(rangeExportText(rangeResult.result))}>复制</button>
              {rangeResult.copied && <span style={styles.muted}>{rangeResult.copied}</span>}
            </>
          ) : (
            <div style={styles.bannerDanger}>{rangeExportFailureText(rangeResult.result)}</div>
          )}
        </div>
      )}

      <div style={styles.sectionHeader}>连续失败事件（{events.length}）</div>
      {eventsBanner && <div style={eventsBanner.tone === "danger" ? styles.bannerDanger : styles.bannerMuted}>{eventsBanner.text}</div>}
      {!eventsBanner && events.length === 0 && <div style={styles.emptyText}>当前筛选下没有连续失败事件</div>}
      {events.map(event => (
        <EventRow
          key={event.event_id}
          event={event}
          expanded={!!expandedEvents[event.event_id]}
          onToggle={() => setExpandedEvents(current => ({ ...current, [event.event_id]: !current[event.event_id] }))}
          exporting={exporting?.eventId === event.event_id ? exporting.format : null}
          exportResult={exportResult?.eventId === event.event_id ? exportResult : null}
          onExport={format => exportEvent(event.event_id, format)}
          onCopy={copyExport}
        />
      ))}

      <div style={styles.sectionHeader}>操作明细（{operations.length}）</div>
      {operationsBanner && <div style={operationsBanner.tone === "danger" ? styles.bannerDanger : styles.bannerMuted}>{operationsBanner.text}</div>}
      {!operationsBanner && operations.length === 0 && <div style={styles.emptyText}>当前筛选下没有操作记录</div>}
      {Object.entries(groups).map(([threadId, ops]) => (
        <div key={threadId} style={{ marginBottom: 8 }}>
          <div style={styles.groupHeader}>#{threadId}</div>
          {ops.map(op => (
            <OperationRow
              key={op.id}
              op={op}
              event={eventForOperation(events, op)}
              expanded={!!expandedOps[op.id]}
              onToggle={() => setExpandedOps(current => ({ ...current, [op.id]: !current[op.id] }))}
            />
          ))}
        </div>
      ))}
    </div>
  )
}

function EventRow({ event, expanded, onToggle, exporting, exportResult, onExport, onCopy }: {
  event: FailureEvent
  expanded: boolean
  onToggle: () => void
  exporting: HistoryExportFormat | null
  exportResult: { eventId: string; result: HistoryExportResult; copied?: string } | null
  onExport: (format: HistoryExportFormat) => void
  onCopy: (text: string) => void
}) {
  const legacy = attributionLabel(event)
  return (
    <div style={styles.eventRow}>
      <button type="button" style={styles.rowToggle} aria-expanded={expanded} onClick={onToggle}>
        <span style={event.outcome === "failed" ? styles.badgeDanger : styles.badgeWarning}>{outcomeLabel(event.outcome)}</span>
        <span style={styles.mono}>{event.tool_name}</span>
        <span style={styles.muted}>×{event.attempt_count}</span>
        <span style={styles.muted}>{event.first_at.slice(11, 19)}–{event.last_at.slice(11, 19)}</span>
        <span style={styles.badge}>{failureClassLabel(event.failure_class)}</span>
        <span style={event.stage === "confirmation" ? styles.badgeWarning : styles.badge}>{stageLabel(event.stage)}</span>
        {legacy && <span style={styles.badgeWarning}>{legacy}</span>}
      </button>
      <div style={styles.muted}>{terminalLabel(event)}</div>
      {expanded && (
        <div style={styles.expanded}>
          <div style={styles.muted}>事件 {event.event_id} · 线程 {event.thread_id} · 执行 {event.execution_id ?? "未归属"} · worker {event.worker_id ?? "—"} · run {event.run_id ?? "—"}</div>
          <table style={styles.table}>
            <thead>
              <tr>
                <th style={styles.th}>开始</th>
                <th style={styles.th}>耗时</th>
                <th style={styles.th}>结果</th>
                <th style={styles.th}>分类</th>
                <th style={styles.th}>阶段</th>
                <th style={styles.th}>错误码</th>
                <th style={styles.th}>错误文本</th>
                <th style={styles.th}>tab</th>
              </tr>
            </thead>
            <tbody>
              {event.attempts.map(attempt => (
                <tr key={`${attempt.operation_id}-${attempt.started_at}`}>
                  <td style={styles.td}>{attempt.started_at.slice(11, 19)}</td>
                  <td style={styles.td}>{attempt.duration_ms} ms</td>
                  <td style={styles.td}>{outcomeLabel(attempt.outcome)}</td>
                  <td style={styles.td}>{failureClassLabel(attempt.failure_class)}</td>
                  <td style={styles.td}>{attempt.stage === "confirmation" ? "确认" : "其余"}</td>
                  <td style={styles.td}>{attemptErrorLabel(attempt)}</td>
                  <td style={styles.td}>{attemptErrorTextLabel(attempt)}</td>
                  <td style={styles.td}>{attempt.tab_id ?? "—"}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <div style={styles.evidence}>
            <div style={styles.evidenceTitle}>证据边界</div>
            {evidenceLines(event).map(line => <div key={line} style={styles.muted}>{line}</div>)}
          </div>
          <div style={styles.exportBar}>
            <button type="button" style={styles.button} disabled={!!exporting} onClick={() => onExport("json")}>
              {exporting === "json" ? "导出中…" : "导出 JSON"}
            </button>
            <button type="button" style={styles.button} disabled={!!exporting} onClick={() => onExport("markdown")}>
              {exporting === "markdown" ? "导出中…" : "导出 Markdown"}
            </button>
          </div>
          {exportResult && (
            <div style={styles.exportBox}>
              {isExportFailure(exportResult.result) ? (
                <div style={styles.bannerDanger}>{exportFailureText(exportResult.result)}</div>
              ) : (
                <>
                  <div style={styles.muted}>
                    {exportResult.result.format === "markdown" ? "Markdown" : "JSON"} · schema_version {exportResult.result.schema_version}
                  </div>
                  <pre style={styles.pre}>{exportText(exportResult.result)}</pre>
                  <button type="button" style={styles.button} onClick={() => onCopy(exportText(exportResult.result))}>复制</button>
                  {exportResult.copied && <span style={styles.muted}>{exportResult.copied}</span>}
                </>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  )
}

function OperationRow({ op, event, expanded, onToggle }: {
  op: OperationRecord
  event: FailureEvent | null
  expanded: boolean
  onToggle: () => void
}) {
  const legacy = isLegacyOperation(op)
  return (
    <div>
      <button type="button" style={styles.rowToggle} aria-expanded={expanded} onClick={onToggle}>
        <span style={{ color: op.success ? tokens.success : tokens.danger }}>{op.success ? "✓" : "✗"}</span>
        <span style={styles.mono}>{op.tool_name}</span>
        <span style={styles.muted}>{op.created_at?.slice(11, 19)}</span>
        {event && <span style={styles.badge}>{outcomeLabel(event.outcome)} · {failureClassLabel(event.failure_class)}</span>}
        {legacy && <span style={styles.badgeWarning}>旧数据·未归属执行</span>}
      </button>
      {expanded && (
        <div style={styles.expanded}>
          <div style={styles.muted}>结果：{operationResultLabel(op, event)}</div>
          <div style={styles.muted}>库内错误码：{operationErrorCodeLabel(op)}</div>
          <div style={styles.muted}>错误：{operationErrorTextLabel(op)}</div>
          <div style={styles.muted}>tool_call_id：{op.tool_call_id ?? "—"} · 执行：{op.execution_id ?? "—"} · run：{op.run_id ?? "—"} · worker：{op.worker_id ?? "—"} · tab：{op.tab_id ?? "—"} · 耗时：{op.duration_ms} ms</div>
          {event && <div style={styles.muted}>事件链：属于事件 {event.event_id}（共 {event.attempt_count} 次尝试）</div>}
          <div style={styles.evidence}>
            <div style={styles.evidenceTitle}>证据边界</div>
            {operationEvidenceLines(op).map(line => <div key={line} style={styles.muted}>{line}</div>)}
          </div>
        </div>
      )}
    </div>
  )
}

const styles = {
  panelContent: { padding: "10px 12px" },
  filterBar: { display: "flex", flexWrap: "wrap" as const, gap: 6, alignItems: "center", marginBottom: 8 },
  filterItem: { display: "flex", alignItems: "center", gap: 4, fontSize: 11, color: tokens.textSecondary },
  control: { fontSize: 11, fontFamily: tokens.font, color: tokens.text, background: tokens.bgElevated, border: `1px solid ${tokens.border}`, borderRadius: 4, padding: "2px 4px" },
  button: { fontSize: 11, fontFamily: tokens.font, color: tokens.text, background: tokens.bgMuted, border: `1px solid ${tokens.border}`, borderRadius: 4, padding: "2px 8px", cursor: "pointer" },
  sectionHeader: { fontSize: 11, fontWeight: 600, color: tokens.textSecondary, margin: "8px 0 4px" },
  groupHeader: { fontSize: 11, fontWeight: 600, fontFamily: tokens.fontMono, color: tokens.accent, marginBottom: 2 },
  emptyText: { color: tokens.textSecondary, fontSize: 12, textAlign: "center" as const, padding: 12 },
  bannerDanger: { color: tokens.danger, background: tokens.dangerSoft, border: `1px solid ${tokens.dangerBorder}`, borderRadius: 4, fontSize: 11, padding: "4px 6px", margin: "4px 0" },
  bannerMuted: { color: tokens.textSecondary, fontSize: 11, padding: "4px 6px" },
  eventRow: { border: `1px solid ${tokens.border}`, borderRadius: 4, padding: 4, marginBottom: 6 },
  rowToggle: { display: "flex", alignItems: "center", gap: 6, width: "100%", background: "transparent", border: "none", padding: 0, cursor: "pointer", textAlign: "left" as const, color: tokens.text, fontFamily: tokens.font, fontSize: 11 },
  mono: { fontFamily: tokens.fontMono, fontSize: 11, flex: 1 },
  muted: { color: tokens.textMuted, fontSize: 11 },
  badge: { fontSize: 10, color: tokens.textSecondary, background: tokens.bgMuted, borderRadius: 3, padding: "1px 4px" },
  badgeDanger: { fontSize: 10, color: tokens.danger, background: tokens.dangerSoft, borderRadius: 3, padding: "1px 4px" },
  badgeWarning: { fontSize: 10, color: tokens.warningText, background: tokens.warningSoft, borderRadius: 3, padding: "1px 4px" },
  expanded: { marginTop: 4, paddingLeft: 6, borderLeft: `2px solid ${tokens.border}` },
  table: { width: "100%", borderCollapse: "collapse" as const, margin: "4px 0" },
  th: { fontSize: 10, color: tokens.textSecondary, textAlign: "left" as const, padding: "2px 4px", borderBottom: `1px solid ${tokens.border}` },
  td: { fontSize: 10, color: tokens.text, padding: "2px 4px", fontFamily: tokens.fontMono },
  evidence: { margin: "4px 0", padding: 4, background: tokens.bgMuted, borderRadius: 4 },
  evidenceTitle: { fontSize: 10, fontWeight: 600, color: tokens.textSecondary },
  exportBar: { display: "flex", gap: 6, margin: "4px 0" },
  confirmBox: { margin: "4px 0", padding: 6, border: `1px solid ${tokens.warningBorder ?? tokens.border}`, borderRadius: 4, background: tokens.warningSoft ?? tokens.bgMuted },
  confirmText: { fontSize: 11, color: tokens.text, marginBottom: 4 },
  exportBox: { margin: "4px 0" },
  pre: { maxHeight: 180, overflow: "auto" as const, fontSize: 10, fontFamily: tokens.fontMono, color: tokens.text, background: tokens.bgElevated, border: `1px solid ${tokens.border}`, borderRadius: 4, padding: 6, whiteSpace: "pre-wrap" as const },
}
