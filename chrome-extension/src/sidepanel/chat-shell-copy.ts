import type { Message } from "./types"

export function parseGenerationLimit(value: unknown): Message["generation_limit"] {
  return value === "output_budget" || value === "context_window" || value === "length" ? value : undefined
}

const OUTCOME_UNKNOWN_DEFAULT_DETAIL =
  "操作已发出但未取得可信终态回执，已停止后续动作。请人工检查目标页面结果后再决定下一步，切勿自动重试。"

export function sanitizeInterruptionError(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined
  // Strip control / bidi characters and clamp length to prevent log/control injection.
  const cleaned = value
    .replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g, " ")
    .replace(/\s+/g, " ")
    .trim()
  if (!cleaned) return undefined
  return cleaned.length > 400 ? `${cleaned.slice(0, 399)}…` : cleaned
}

export function isOutcomeUnknownNotice(error?: string): boolean {
  if (!error) return false
  return (
    error.includes("未取得可信终态回执") ||
    error.includes("未确认终态") ||
    error.includes("未确认外站文档") ||
    error.includes("OutcomeUnknown") ||
    (error.includes("请人工检查页面") && error.includes("勿自动重试"))
  )
}

export interface InterruptionBanner {
  kind: "outcome_unknown" | "interrupted"
  title: string
  detail: string
  suppressRetry: boolean
}

/**
 * Visible failure / interruption / OutcomeUnknown notice for assistant rows,
 * independent of whether partial assistant text is present (`R16-P1-08`).
 */
export function interruptionNotice(msg: {
  role?: Message["role"]
  interrupted?: boolean
  error?: string
  outcome_unknown?: boolean
  local_only?: boolean
}): InterruptionBanner | null {
  if (msg.role === "user") return null
  const detail = sanitizeInterruptionError(msg.error)
  const unknown = msg.outcome_unknown === true || isOutcomeUnknownNotice(detail)
  if (unknown) {
    const hasManualCheckGuidance =
      !!detail &&
      (detail.includes("检查页面") || detail.includes("核对")) &&
      (detail.includes("勿自动重试") || detail.includes("不要自动重试"))
    return {
      kind: "outcome_unknown",
      title: "操作结果未确认 · 禁止自动重试",
      detail: hasManualCheckGuidance ? detail : OUTCOME_UNKNOWN_DEFAULT_DETAIL,
      suppressRetry: true,
    }
  }
  // Local-only rejection notices (e.g. secondary steer `queue_full` while primary
  // streaming continues, or rejected `chat.regenerate`) did NOT interrupt an active
  // primary reply and MUST NOT display a false interruption banner (`R33-P2-06`).
  if (msg.local_only === true && msg.interrupted !== true) {
    return null
  }
  if (msg.interrupted === true || detail) {
    return {
      kind: "interrupted",
      title: "本轮回复已中断",
      detail: detail || "本轮回复未完成或未能保存完整状态，请检查上下文后继续。",
      suppressRetry: false,
    }
  }
  return null
}

export function truncationHonestyChip(msg: {
  content?: string
  reasoning_content?: string
  truncated?: boolean
  incomplete_tools?: boolean
  finish_reason?: string | null
  generation_limit?: Message["generation_limit"]
  tool_calls?: unknown[]
}): string | null {
  if (msg.tool_calls?.length && !msg.incomplete_tools) return null
  const content = String(msg.content || "").trim()
  const reasoning = String(msg.reasoning_content || "").trim()
  const reason = String(msg.finish_reason || "").toLowerCase()
  if (reason === "aborted" || reason === "abort") return "已停止生成"
  const limit = parseGenerationLimit(msg.generation_limit)
  if (limit === "context_window" || reason === "model_context_window_exceeded" || reason === "context_length_exceeded") {
    return "已到上下文上限"
  }
  if (limit === "output_budget" || reason === "max_tokens" || reason === "max_output_tokens") {
    return !content && reasoning ? "思考用尽输出上限" : "单次输出预算用尽"
  }
  if (limit === "length" || reason === "length" || msg.truncated) return "达到长度限制"
  if (!content && reasoning) return "模型未返回内容"
  return null
}

export interface OutcomeUnknownTarget {
  tabId?: number
  url?: string
  navigationKey?: string
}

/** Validate opaque HMAC navigation_key carried on native OutcomeUnknown recovery frames (`R48-P1-10`). */
export function sanitizeOutcomeUnknownNavigationKey(raw: unknown): string | undefined {
  if (typeof raw !== "string") return undefined
  const trimmed = raw.trim()
  return /^[0-9a-f]{16,128}$/i.test(trimmed) ? trimmed : undefined
}

/** Normalize an originating http(s) URL for OutcomeUnknown recovery (no credentials; preserves SPA hash routes, `R44-P1-06`, `R46-P1-11`). */
export function sanitizeOutcomeUnknownUrl(raw: unknown): string | undefined {
  if (typeof raw !== "string") return undefined
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 2048) return undefined
  try {
    const parsed = new URL(trimmed)
    if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || parsed.username || parsed.password) {
      return undefined
    }
    return parsed.href
  } catch {
    return undefined
  }
}

function positiveTabId(raw: unknown): number | undefined {
  return typeof raw === "number" && Number.isSafeInteger(raw) && raw > 0 ? raw : undefined
}

function parseTargetFromRecord(rec: unknown): OutcomeUnknownTarget {
  if (!rec || typeof rec !== "object" || Array.isArray(rec)) return {}
  const r = rec as Record<string, unknown>
  const nestedData =
    r.data && typeof r.data === "object" && !Array.isArray(r.data)
      ? (r.data as Record<string, unknown>)
      : undefined
  const tabId =
    positiveTabId(r.tabId) ??
    positiveTabId(r.tab_id) ??
    positiveTabId(nestedData?.tabId) ??
    positiveTabId(nestedData?.tab_id)
  const url =
    sanitizeOutcomeUnknownUrl(r.url) ??
    sanitizeOutcomeUnknownUrl(r.target_url) ??
    sanitizeOutcomeUnknownUrl(nestedData?.url) ??
    sanitizeOutcomeUnknownUrl(nestedData?.target_url)
  return {
    ...(tabId !== undefined ? { tabId } : {}),
    ...(url !== undefined ? { url } : {}),
  }
}

/**
 * Extract the originating browser tab/URL from ONE single OutcomeUnknown operation
 * (`R44-P1-06`, `R47-P1-08`).
 * - If the OutcomeUnknown message itself carries authoritative `outcome_unknown_tab_id`
 *   or `outcome_unknown_url`, returns ONLY that target without walking older tool rows.
 * - Otherwise inspects same-turn non-user rows newest-first, skips explicitly succeeded
 *   operations (`success === true && outcome_unknown !== true`), and binds strictly to the
 *   SINGLE latest non-succeeded operation (NEVER combining `tabId` from an earlier succeeded
 *   operation with `url` from a later tab-less operation!).
 * - Returns `null` if no originating target belongs to that uncertain operation.
 */
export function extractOutcomeUnknownTarget(
  messages: readonly Message[],
  messageId: string,
): OutcomeUnknownTarget | null {
  const idx = messages.findIndex((m) => m.id === messageId)
  if (idx < 0) return null

  const root = messages[idx]!
  const rootTabId = positiveTabId(root.outcome_unknown_tab_id)
  const rootUrl = sanitizeOutcomeUnknownUrl(root.outcome_unknown_url)
  const rootNavKey = sanitizeOutcomeUnknownNavigationKey(root.outcome_unknown_navigation_key)
  if (rootTabId !== undefined || rootUrl !== undefined || rootNavKey !== undefined) {
    return {
      ...(rootTabId !== undefined ? { tabId: rootTabId } : {}),
      ...(rootUrl !== undefined ? { url: rootUrl } : {}),
      ...(rootNavKey !== undefined ? { navigationKey: rootNavKey } : {}),
    }
  }

  const isExplicitSuccess = (rec: unknown): boolean => {
    if (!rec || typeof rec !== "object" || Array.isArray(rec)) return false
    const r = rec as Record<string, unknown>
    return r.success === true && r.outcome_unknown !== true
  }

  const normalizeSingle = (t: OutcomeUnknownTarget): OutcomeUnknownTarget | null => {
    if (t.tabId === undefined && t.url === undefined && t.navigationKey === undefined) return null
    return {
      ...(t.tabId !== undefined ? { tabId: t.tabId } : {}),
      ...(t.url !== undefined ? { url: t.url } : {}),
      ...(t.navigationKey !== undefined ? { navigationKey: t.navigationKey } : {}),
    }
  }

  for (let i = idx; i >= 0; i -= 1) {
    const m = messages[i]!
    if (i < idx && m.role === "user") break
    if (i < idx) {
      const msgTabId = positiveTabId(m.outcome_unknown_tab_id)
      const msgUrl = sanitizeOutcomeUnknownUrl(m.outcome_unknown_url)
      const msgNavKey = sanitizeOutcomeUnknownNavigationKey(m.outcome_unknown_navigation_key)
      if (msgTabId !== undefined || msgUrl !== undefined || msgNavKey !== undefined) {
        return normalizeSingle({ tabId: msgTabId, url: msgUrl, navigationKey: msgNavKey })
      }
    }
    if (Array.isArray(m.tool_calls)) {
      for (let j = m.tool_calls.length - 1; j >= 0; j -= 1) {
        const tc = m.tool_calls[j] as any
        if (isExplicitSuccess(tc?.result)) continue
        const fromResult = parseTargetFromRecord(tc?.result)
        const fromParams = parseTargetFromRecord(tc?.params)
        let fromArgs: OutcomeUnknownTarget = {}
        if (typeof tc?.function?.arguments === "string") {
          try {
            fromArgs = parseTargetFromRecord(JSON.parse(tc.function.arguments))
          } catch {
            /* malformed tool arguments are ignored */
          }
        }
        return normalizeSingle({
          tabId: fromResult.tabId ?? fromParams.tabId ?? fromArgs.tabId,
          url: fromResult.url ?? fromParams.url ?? fromArgs.url,
        })
      }
    }
    if (m.role === "tool" && typeof m.content === "string" && m.content.trim().startsWith("{")) {
      try {
        const parsed = JSON.parse(m.content)
        if (isExplicitSuccess(parsed)) continue
        return normalizeSingle(parseTargetFromRecord(parsed))
      } catch {
        /* non-JSON tool body */
      }
    }
  }

  return null
}

export interface MessageRowMemoProps {
  msg: Message
  activeThreadId: string | null
  sendShortcut: string
  isLast?: boolean
  isPendingUpload?: boolean
  reasoningFolded?: boolean
  showReasoningMode: string
  exportIncludeReasoning: boolean
  outcomeUnknownTabId?: number
  outcomeUnknownUrl?: string
  outcomeUnknownNavigationKey?: string
}

/**
 * Custom React.memo comparator for `MessageRow` (`R17-P1-11`).
 * Must include all rendered failure / interruption / honesty / metadata fields so
 * hydrated `interrupted` / `error` / `outcome_unknown` updates re-render immediately.
 */
export function areMessageRowPropsEqual(
  prev: MessageRowMemoProps,
  next: MessageRowMemoProps,
): boolean {
  return (
    prev.msg.id === next.msg.id &&
    prev.msg.role === next.msg.role &&
    prev.msg.content === next.msg.content &&
    prev.msg.reasoning_content === next.msg.reasoning_content &&
    prev.msg.tool_calls === next.msg.tool_calls &&
    prev.msg.attachments === next.msg.attachments &&
    prev.msg.files === next.msg.files &&
    prev.msg.interrupted === next.msg.interrupted &&
    prev.msg.error === next.msg.error &&
    prev.msg.outcome_unknown === next.msg.outcome_unknown &&
    prev.msg.truncated === next.msg.truncated &&
    prev.msg.incomplete_tools === next.msg.incomplete_tools &&
    prev.msg.finish_reason === next.msg.finish_reason &&
    prev.msg.generation_limit === next.msg.generation_limit &&
    prev.msg.retrieved_sources === next.msg.retrieved_sources &&
    prev.msg.knowledge_routing === next.msg.knowledge_routing &&
    prev.msg.shellEnableNavigation === next.msg.shellEnableNavigation &&
    prev.activeThreadId === next.activeThreadId &&
    prev.sendShortcut === next.sendShortcut &&
    prev.isLast === next.isLast &&
    prev.isPendingUpload === next.isPendingUpload &&
    prev.reasoningFolded === next.reasoningFolded &&
    prev.showReasoningMode === next.showReasoningMode &&
    prev.exportIncludeReasoning === next.exportIncludeReasoning &&
    prev.outcomeUnknownTabId === next.outcomeUnknownTabId &&
    prev.outcomeUnknownUrl === next.outcomeUnknownUrl &&
    prev.outcomeUnknownNavigationKey === next.outcomeUnknownNavigationKey
  )
}

export const CHAT_SHELL_TITLE_PAGE = "想了解这页的什么？"
export const CHAT_SHELL_TITLE_NONE = "今天想聊点什么？"
export const CHAT_SHELL_PAGE_CHIP_PREFIX = "当前页："
export const CHAT_SHELL_CHIPS = [
  { label: "总结页面要点", fill: "请总结当前页面的要点" },
  { label: "用通俗的话解释", fill: "用更简单的话讲这一页在干什么" },
  { label: "看看有哪些可执行的操作", fill: "列出当前页我可以替你执行的操作" },
] as const

export function chatShellEmpty(pageTitle: string | null): {
  title: string
  pageChip: string | null
  chips: { label: string; fill: string }[]
} {
  const title = (pageTitle || "").trim()
  if (!title) {
    return { title: CHAT_SHELL_TITLE_NONE, pageChip: null, chips: [] }
  }
  return {
    title: CHAT_SHELL_TITLE_PAGE,
    pageChip: `${CHAT_SHELL_PAGE_CHIP_PREFIX}${title}`,
    chips: CHAT_SHELL_CHIPS.map((c) => ({ label: c.label, fill: c.fill })),
  }
}
