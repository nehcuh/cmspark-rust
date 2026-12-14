import type { FailureAttempt, FailureClass, FailureEvent, FailureOutcome, FailureStage, HistoryReadState, OperationRecord } from "../types"

/**
 * #944 历史面板的纯逻辑：筛选、标签、事件链关联与读取状态。
 * 组件只负责渲染；这里的每个函数都能单独验证。
 */

export type HistoryFilters = {
  /** null = 全部线程；否则只查当前线程。 */
  threadId: string | null
  /** 工具名子串（不区分大小写），在已加载的记录里筛。 */
  tool: string
  /** datetime-local 值；空串表示不限。 */
  from: string
  to: string
  failedOnly: boolean
  /** 连续失败事件的最小尝试次数。 */
  minAttempts: number
}

export const DEFAULT_HISTORY_FILTERS: HistoryFilters = {
  threadId: null,
  tool: "",
  from: "",
  to: "",
  failedOnly: false,
  minAttempts: 1,
}

export const OPERATIONS_LIMIT = 200
export const EVENTS_LIMIT = 50

/** datetime-local → 可与库内 ISO 字符串比较的 ISO 串。 */
export function toIsoBound(value: string, end: boolean): string | undefined {
  if (!value) return undefined
  const parsed = new Date(value)
  if (Number.isNaN(parsed.getTime())) return undefined
  return new Date(parsed.getTime() + (end ? 59_999 : 0)).toISOString()
}

/** 操作明细的查询参数。工具名走客户端子串筛选，不做服务端精确匹配。 */
export function operationsQuery(filters: HistoryFilters, activeThreadId: string | null) {
  return {
    ...(filters.threadId && activeThreadId ? { thread_id: activeThreadId } : {}),
    ...(toIsoBound(filters.from, false) ? { from: toIsoBound(filters.from, false)! } : {}),
    ...(toIsoBound(filters.to, true) ? { to: toIsoBound(filters.to, true)! } : {}),
    limit: OPERATIONS_LIMIT,
  }
}

/** 连续失败事件的查询参数。 */
export function eventsQuery(filters: HistoryFilters, activeThreadId: string | null) {
  return {
    ...(filters.threadId && activeThreadId ? { thread_id: activeThreadId } : {}),
    ...(toIsoBound(filters.from, false) ? { from: toIsoBound(filters.from, false)! } : {}),
    ...(toIsoBound(filters.to, true) ? { to: toIsoBound(filters.to, true)! } : {}),
    // #944: 「工具名筛选」必须与操作列表同一作用域——服务端先筛，limit 之后的匹配才不会被截掉。
    ...(filters.tool.trim() ? { tool_name: filters.tool.trim() } : {}),
    min_attempts: Math.max(1, Math.trunc(filters.minAttempts) || 1),
    limit: EVENTS_LIMIT,
  }
}

/** 在服务端返回的结果上再收窄：仅失败 + 工具子串 + 时间窗。 */
export function filterOperations(operations: OperationRecord[], filters: HistoryFilters): OperationRecord[] {
  const tool = filters.tool.trim().toLowerCase()
  const from = toIsoBound(filters.from, false)
  const to = toIsoBound(filters.to, true)
  return operations.filter(op => {
    if (filters.failedOnly && op.success === 1) return false
    if (tool && !op.tool_name.toLowerCase().includes(tool)) return false
    if (from && op.created_at < from) return false
    if (to && op.created_at > to) return false
    return true
  })
}

/**
 * 失败事件同样受「工具名筛选」约束：与操作列表用同一套字面子串语义。
 * 服务端已按 tool_name 过滤；这里再收窄一次，保证回执在途时界面不会先显示上一轮的宽列表。
 */
export function filterEvents(events: FailureEvent[], filters: HistoryFilters): FailureEvent[] {
  const tool = filters.tool.trim().toLowerCase()
  if (!tool) return events
  return events.filter(event => event.tool_name.toLowerCase().includes(tool))
}

/** 旧库行没有关联列：不能猜归属，只能标出来。 */
export function isLegacyOperation(op: OperationRecord): boolean {
  return !op.tool_call_id && !op.execution_id
}

export function outcomeLabel(outcome: FailureOutcome): string {
  return outcome === "denied" ? "已拒绝" : outcome === "cancelled" ? "已取消" : "失败"
}

export function failureClassLabel(value: FailureClass): string {
  const labels: Record<FailureClass, string> = {
    denied: "拒绝",
    cancelled: "取消",
    permission: "权限",
    not_found: "未找到",
    busy: "占用",
    timeout: "超时",
    network: "网络",
    rate_limited: "限流",
    invalid_input: "输入无效",
    unavailable: "不可用",
    internal: "内部",
    mixed: "混合",
    unknown: "未知",
  }
  return labels[value] ?? "未知"
}

/** 终态必须连来源一起说：被取代的执行不能借用新终态。 */
export function terminalLabel(event: FailureEvent): string {
  if (event.terminal_source === "execution_superseded") {
    return `终态 ${event.final_terminal ?? "未知"}（该执行已被取代，不借用新终态）`
  }
  if (event.terminal_source === "unknown" || !event.final_terminal) return "终态未知"
  return `终态 ${event.final_terminal}`
}

/** 阶段文案：execution 读作「不是确认通道失败」，不能当成「工具一定执行过」。 */
export function stageLabel(stage: FailureStage | null): string {
  if (stage === "confirmation") return "确认阶段（工具未执行）"
  if (stage === "execution") return "其余阶段（非确认通道失败）"
  return "—"
}

export function attributionLabel(event: FailureEvent): string | null {
  return event.attribution === "legacy_unattributed" ? "旧数据·未归属执行" : null
}

/** 未知诊断码只留指纹，不当明文。 */
export function attemptErrorLabel(attempt: FailureAttempt): string {
  if (attempt.error_code && attempt.error_code_known) return attempt.error_code
  if (attempt.error_code_fingerprint) return `未知码（指纹 ${attempt.error_code_fingerprint}）`
  return "无错误码"
}

export function attemptErrorTextLabel(attempt: FailureAttempt): string {
  return attempt.error_fingerprint ? `已脱敏（指纹 ${attempt.error_fingerprint}）` : "无错误文本"
}

/** 事件链：一条操作行属于哪个连续失败事件。 */
/**
 * 操作行 → 连续失败事件。只在有**直接证据**时关联：
 *
 * 1. 主键证据（权威）：这条操作自己的 `id` 出现在事件的某次尝试 `operation_id` 里。
 *    同一线程的不同执行可以复用同一个 `tool_call_id`（真实反例：两次 close_tab 都叫
 *    `call-reuse-same`），此时只有主键能区分两个事件。
 * 2. 旧数据：事件的尝试没有可比对的主键时，只有当该 `tool_call_id` 在同线程的事件尝试里
 *    **唯一**出现才关联；出现多次说明无法分辨，不关联。
 *
 * 成功行不关联——成功会关闭连续失败，它不属于任何失败组；没有 `tool_call_id` 的旧行不关联
 * （缺失或不明旧数据保持 fail-closed）；尝试带主键而本行也有主键却不匹配时不关联——那说明
 * 这条操作属于别的事件，或它的事件不在当前列表里。
 */
export function eventForOperation(events: FailureEvent[], op: OperationRecord): FailureEvent | null {
  if (op.success === 1) return null
  if (!op.tool_call_id) return null
  const attempts = events
    .filter(event => event.thread_id === op.thread_id)
    .flatMap(event => event.attempts.map(attempt => ({ event, attempt })))

  if (hasPrimaryKey(op.id)) {
    const byPrimaryKey = attempts.filter(({ attempt }) => attempt.operation_id === op.id)
    if (byPrimaryKey.length === 1) return byPrimaryKey[0].event
    // 同一主键出现在多个尝试里无法分辨归属，不猜。
    if (byPrimaryKey.length > 1) return null
  }

  const byCallId = attempts.filter(({ attempt }) => attempt.tool_call_id === op.tool_call_id)
  if (byCallId.length !== 1) return null
  const only = byCallId[0]
  // 尝试带可比对主键却不等于本行主键：不属于它。
  if (hasPrimaryKey(op.id) && hasPrimaryKey(only.attempt.operation_id)) return null
  return only.event
}

/** 只有正整数主键才可比对；后端对读不到主键的旧行写 0，缺省字段视为没有主键。 */
function hasPrimaryKey(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value > 0
}

/** 展开行的「结果」文案：成功行永远显示成功，不借用任何失败事件的结果。 */
export function operationResultLabel(op: OperationRecord, event: FailureEvent | null): string {
  if (op.success === 1) return "成功"
  return event ? outcomeLabel(event.outcome) : "失败"
}

/** 证据边界：面板必须说清哪些内容不在里面。 */
export function evidenceLines(event: FailureEvent): string[] {
  return [
    `schema_version ${event.schema_version}`,
    `来源 ${event.evidence.source}（保留 ${event.evidence.retention_days} 天）`,
    "不含 params、result 与错误原文；错误只留指纹",
    `自动重试：${event.auto_retry ? "有" : "无（拒绝与取消不得重试）"}`,
  ]
}

/**
 * 操作行的库内错误码：只有 companion 标成已知诊断码的码才显示明文；
 * 未知码只给指纹。旧行没有 known 标记时也不显示明文。
 */
export function operationErrorCodeLabel(op: OperationRecord): string {
  if (op.error_code && op.error_code_known === true) return op.error_code
  if (op.error_code_fingerprint) return `未知码（指纹 ${op.error_code_fingerprint}）`
  if (op.error_code) return "有错误码（未标已知，面板不显示明文）"
  return "无错误码"
}

/** 错误文本不进视图：只显示指纹，不显示入库原文。 */
export function operationErrorTextLabel(op: OperationRecord): string {
  if (op.error_fingerprint) return `已脱敏（指纹 ${op.error_fingerprint}）`
  return op.error ? "有错误文本（未给指纹，面板不显示原文）" : "无错误文本"
}

export function operationEvidenceLines(op: OperationRecord): string[] {
  return [
    "错误原文不进面板视图与导出，只给指纹；未知诊断码同样只给指纹",
    op.tool_call_id || op.execution_id ? "关联列来自本次执行" : "旧库行没有关联列，未猜归属",
    "导出事件包不含 params、result 与错误原文",
  ]
}

export type ReadBanner = { tone: "danger" | "muted"; text: string } | null

/** 把回执里的读取状态翻译成面板可显示的横幅。 */
export function readStateFromMessage(msg: { error?: unknown; unreadable?: unknown }): HistoryReadState {
  if (msg.unreadable === true) {
    return { status: "unreadable", error: typeof msg.error === "string" ? msg.error : undefined }
  }
  if (typeof msg.error === "string" && msg.error) return { status: "error", error: msg.error }
  return { status: "ready" }
}

/** 空列表与读取失败必须可分辨。 */
export function readBanner(read: HistoryReadState): ReadBanner {
  if (read.status === "unreadable") {
    return { tone: "danger", text: `读取历史失败：${read.error ?? "history.db 不可读"}（这不是「暂无记录」）` }
  }
  if (read.status === "error") return { tone: "danger", text: `读取失败：${read.error ?? "未知错误"}` }
  if (read.status === "loading") return { tone: "muted", text: "读取中…" }
  return null
}
