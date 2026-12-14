import type { ExportedOperation, FailureEvent, HistoryExportEvidence } from "../types"

/**
 * #944 单事件导出通道。
 *
 * 事件包与列表刷新共用同一个 `history.failure_events` 回执，所以这里用「等待中的导出
 * 请求」把回执分路：只有恰好一个事件且 event_id 匹配才算导出结果，其余一律留给列表。
 * 读取失败优先交给等待中的导出——库读不出来时，导出必须给出可见失败而不是空包。
 */

export type HistoryExportFormat = "json" | "markdown"

export type HistoryExportSuccess = {
  ok: true
  format: HistoryExportFormat
  events: FailureEvent[]
  markdown?: string
  schema_version: number
}

export type HistoryExportFailure = { ok: false; error: string; unreadable?: boolean }

export type HistoryExportResult = HistoryExportSuccess | HistoryExportFailure

/**
 * 显式类型谓词：plasmo 基础 tsconfig 关闭了 strictNullChecks，
 * 靠 `ok` 字面量收窄拿不到失败分支，这里不依赖收窄。
 */
export function isExportFailure(result: HistoryExportResult): result is HistoryExportFailure {
  return result.ok === false
}

/** 取消一个已登记的超时；调用后不再触发。 */
export type CancelTimer = () => void

type Pending = {
  eventId: string
  format: HistoryExportFormat
  resolve: (result: HistoryExportResult) => void
  cancelTimer: CancelTimer
}

let pending: Pending | null = null

function startTimeout(ms: number, onTimeout: () => void): CancelTimer {
  const handle = setTimeout(onTimeout, ms)
  return () => clearTimeout(handle)
}

/** 面板在发消息前登记；同一时刻只允许一个导出在飞。 */
export function requestHistoryExport(
  eventId: string,
  format: HistoryExportFormat,
  timeoutMs = 60000,
): Promise<HistoryExportResult> {
  cancelHistoryExport()
  return new Promise(resolve => {
    const cancelTimer = startTimeout(timeoutMs, () => {
      if (pending?.eventId === eventId && pending.format === format) pending = null
      resolve({ ok: false, error: "导出超时：没有收到事件包回执（确认未在 60 秒内完成）" })
    })
    pending = { eventId, format, resolve, cancelTimer }
  })
}

export function cancelHistoryExport(): void {
  if (!pending) return
  pending.cancelTimer()
  pending = null
}

/** 交给等待中的导出则返回 true；返回 false 表示这是列表刷新回执。 */
export function deliverHistoryExport(msg: {
  events?: unknown
  markdown?: unknown
  error?: unknown
  unreadable?: unknown
}): boolean {
  if (!pending) return false
  const current = pending
  const unreadable = msg.unreadable === true
  const error = typeof msg.error === "string" && msg.error ? msg.error : undefined
  if (unreadable || error) {
    pending = null
    current.cancelTimer()
    current.resolve({ ok: false, error: error ?? "history.db 不可读", unreadable })
    return true
  }
  const events = Array.isArray(msg.events) ? (msg.events as FailureEvent[]) : []
  if (events.length !== 1 || events[0]?.event_id !== current.eventId) return false
  pending = null
  current.cancelTimer()
  current.resolve({
    ok: true,
    format: current.format,
    events,
    markdown: typeof msg.markdown === "string" ? msg.markdown : undefined,
    schema_version: events[0].schema_version,
  })
  return true
}

/** 导出失败的可见文案：读取失败与普通失败必须可分辨。 */
export function exportFailureText(result: HistoryExportResult): string {
  if (!isExportFailure(result)) return ""
  return result.unreadable ? `读取失败，导出未生成：${result.error}` : `导出失败：${result.error}`
}

/** 导出文本：JSON 带 schema_version 与证据边界字段；Markdown 用后端渲染结果。 */
export function exportText(result: HistoryExportResult): string {
  if (isExportFailure(result)) return ""
  if (result.format === "markdown") return result.markdown ?? ""
  return JSON.stringify({ schema_version: result.schema_version, format: "json", events: result.events }, null, 2)
}

/** #944 时间范围导出：回执是 `history.exported`，与事件包分开登记。 */
export type HistoryRangeExportSuccess = {
  ok: true
  format: HistoryExportFormat
  data: ExportedOperation[]
  markdown?: string
  schema_version: number
  evidence: HistoryExportEvidence
}

export type HistoryRangeExportFailure = { ok: false; error: string; unreadable?: boolean }

export type HistoryRangeExportResult = HistoryRangeExportSuccess | HistoryRangeExportFailure

export function isRangeExportFailure(result: HistoryRangeExportResult): result is HistoryRangeExportFailure {
  return result.ok === false
}

type PendingRange = {
  format: HistoryExportFormat
  resolve: (result: HistoryRangeExportResult) => void
  cancelTimer: CancelTimer
}

let pendingRange: PendingRange | null = null

export function requestHistoryRangeExport(
  format: HistoryExportFormat,
  timeoutMs = 60000,
): Promise<HistoryRangeExportResult> {
  cancelHistoryRangeExport()
  return new Promise(resolve => {
    const cancelTimer = startTimeout(timeoutMs, () => {
      if (pendingRange?.format === format) pendingRange = null
      resolve({ ok: false, error: "导出超时：没有收到时间范围回执（确认未在 60 秒内完成）" })
    })
    pendingRange = { format, resolve, cancelTimer }
  })
}

export function cancelHistoryRangeExport(): void {
  if (!pendingRange) return
  pendingRange.cancelTimer()
  pendingRange = null
}

export function deliverHistoryRangeExport(msg: {
  data?: unknown
  markdown?: unknown
  evidence?: unknown
  schema_version?: unknown
  error?: unknown
  unreadable?: unknown
}): boolean {
  if (!pendingRange) return false
  const current = pendingRange
  const unreadable = msg.unreadable === true
  const error = typeof msg.error === "string" && msg.error ? msg.error : undefined
  if (unreadable || error) {
    pendingRange = null
    current.cancelTimer()
    current.resolve({ ok: false, error: error ?? "history.db 不可读", unreadable })
    return true
  }
  if (!Array.isArray(msg.data)) return false
  pendingRange = null
  current.cancelTimer()
  current.resolve({
    ok: true,
    format: current.format,
    data: msg.data as ExportedOperation[],
    markdown: typeof msg.markdown === "string" ? msg.markdown : undefined,
    schema_version: typeof msg.schema_version === "number" ? msg.schema_version : 1,
    evidence: msg.evidence as HistoryExportEvidence,
  })
  return true
}

export function rangeExportText(result: HistoryRangeExportResult): string {
  if (isRangeExportFailure(result)) return ""
  if (result.format === "markdown") return result.markdown ?? ""
  return JSON.stringify({
    schema_version: result.schema_version,
    format: "json",
    data: result.data,
    evidence: result.evidence,
  }, null, 2)
}

export function rangeExportFailureText(result: HistoryRangeExportResult): string {
  if (!isRangeExportFailure(result)) return ""
  return result.unreadable ? `读取失败，导出未生成：${result.error}` : `导出失败：${result.error}`
}
