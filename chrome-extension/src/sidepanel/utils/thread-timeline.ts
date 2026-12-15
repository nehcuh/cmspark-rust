import { threadRecency } from "../../shared/threads/recency"
import { threadTags } from "./thread-management"
// Thread History IA — calendar grouping + filter helpers (pure).
// Spec: docs/superpowers/specs/2026-08-06-thread-history-ia-product-design.md

export type AcpListMeta = {
  outcome?: "ok" | "partial" | "fail" | "cancelled"
  agent_id?: string
  goal_preview?: string
}

export type TimelineThread = {
  id: string
  user_tags?: string[]
  alias?: string
  created_at?: string
  updated_at?: string
  /** Last persisted transcript row. Human-facing recency; never `updated_at`. */
  last_message_at?: string | null
  /** First user message preview (optional, from companion list enrichment). */
  first_user_preview?: string | null
  agent_role?: "normal" | "orchestrator" | "worker" | string
  parent_thread_id?: string | null
  worker_role_label?: string | null
  message_count?: number
  user_message_count?: number
  /** First-party ACP list meta from companion — never parsed from handback body. */
  acp_list?: AcpListMeta | null
  digest?: {
    tldr?: string
    tags?: string[]
    bullets?: string[]
    extracted_at?: string
    content_fingerprint?: string
    stale?: boolean
  } | null
}

export type DayGroup = {
  /** Local calendar day key YYYY-MM-DD */
  dayKey: string
  /** Display label e.g. 07-28 */
  label: string
  threads: TimelineThread[]
}

export type MonthGroup = {
  /** Local calendar month key YYYY-MM */
  monthKey: string
  /** Display label e.g. 2026-07 */
  label: string
  days: DayGroup[]
  /** Flat count of threads in this month */
  count: number
}

export type TimelineModel = {
  today: TimelineThread[]
  /** Local calendar yesterday (default collapsed — 2026-08-06 adversary lock) */
  yesterday: TimelineThread[]
  months: MonthGroup[]
}

/** Unified fold memory (History IA + settings-thread-compact). */
export const LS_THREAD_LIST_EXPAND = "cmspark.threadList.expand"
/** Legacy key — migrated once into LS_THREAD_LIST_EXPAND. */
export const LS_THREAD_LIST_EXPAND_MONTHS_LEGACY = "cmspark.threadList.expandMonths"

export type ThreadListExpandState = {
  months: string[]
  /** Default true when missing */
  today: boolean
  /** Default false when missing (yesterday collapsed) */
  yesterday: boolean
}

export const DEFAULT_THREAD_LIST_EXPAND: ThreadListExpandState = {
  months: [],
  today: true,
  yesterday: false,
}

export function parseThreadListExpand(raw: string | null): ThreadListExpandState {
  if (!raw) return { ...DEFAULT_THREAD_LIST_EXPAND, months: [] }
  try {
    const parsed = JSON.parse(raw)
    // Legacy: bare string[] of month keys
    if (Array.isArray(parsed)) {
      return {
        months: parsed.filter((x): x is string => typeof x === "string"),
        today: DEFAULT_THREAD_LIST_EXPAND.today,
        yesterday: DEFAULT_THREAD_LIST_EXPAND.yesterday,
      }
    }
    if (parsed && typeof parsed === "object") {
      const months = Array.isArray(parsed.months)
        ? parsed.months.filter((x: unknown): x is string => typeof x === "string")
        : []
      return {
        months,
        today: typeof parsed.today === "boolean" ? parsed.today : DEFAULT_THREAD_LIST_EXPAND.today,
        yesterday:
          typeof parsed.yesterday === "boolean"
            ? parsed.yesterday
            : DEFAULT_THREAD_LIST_EXPAND.yesterday,
      }
    }
  } catch {
    /* ignore */
  }
  return { ...DEFAULT_THREAD_LIST_EXPAND, months: [] }
}

/** Effective open state: search force-open wins when group has matches. */
export function isPinnedGroupOpen(
  key: "today" | "yesterday",
  state: ThreadListExpandState,
  opts: { searchActive: boolean; hasMatches: boolean },
): boolean {
  if (opts.searchActive && opts.hasMatches) return true
  return key === "today" ? state.today : state.yesterday
}

export function isMonthGroupOpen(
  monthKey: string,
  state: ThreadListExpandState,
  opts: { searchActive: boolean; hasMatches: boolean },
): boolean {
  if (opts.searchActive && opts.hasMatches) return true
  return state.months.includes(monthKey)
}

/** Local YYYY-MM-DD for a Date (uses local timezone, not UTC). */
export function localDayKey(d: Date): string {
  const y = d.getFullYear()
  const m = String(d.getMonth() + 1).padStart(2, "0")
  const day = String(d.getDate()).padStart(2, "0")
  return `${y}-${m}-${day}`
}

/** Local YYYY-MM for a Date. */
export function localMonthKey(d: Date): string {
  const y = d.getFullYear()
  const m = String(d.getMonth() + 1).padStart(2, "0")
  return `${y}-${m}`
}

/** Yesterday's local calendar day key. */
export function localYesterdayKey(now: Date = new Date()): string {
  const d = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1)
  return localDayKey(d)
}

function parseTs(iso: string | undefined, fallbackMs: number): Date {
  if (!iso) return new Date(fallbackMs)
  const t = Date.parse(iso)
  if (Number.isNaN(t)) return new Date(fallbackMs)
  return new Date(t)
}

export { threadRecency }

/**
 * Screen-reader name: (preview || alias) AND short id — never one without the other
 * when both exist. Duplicate `cruise-wl` rows stay distinguishable.
 */
export function threadAccessibleName(t: TimelineThread): string {
  const preview = (t.first_user_preview || "").trim()
  const alias = (t.alias || "").trim()
  const left = preview || alias
  const shortId = String(t.id || "").trim().replace(/^#/, "")
  if (left && shortId) return `${left} · #${shortId}`
  if (left) return left
  if (shortId) return `#${shortId}`
  return displayThreadTitle(t)
}

/**
 * Group threads for the default Timeline view.
 * - "今天": local calendar day of `now`, by last_message_at || created_at desc
 * - "昨天": previous local calendar day (P0.5)
 * - History: month → day (threadRecency), months newest-first, days newest-first
 */
export function groupThreadsByCalendar(
  threads: TimelineThread[],
  now: Date = new Date(),
): TimelineModel {
  const todayKey = localDayKey(now)
  const yesterdayKey = localYesterdayKey(now)
  const nowMs = now.getTime()

  const sorted = [...threads].sort((a, b) => {
    const ta = parseTs(threadRecency(a), 0).getTime()
    const tb = parseTs(threadRecency(b), 0).getTime()
    return tb - ta
  })

  const today: TimelineThread[] = []
  const yesterday: TimelineThread[] = []
  const monthMap = new Map<string, Map<string, TimelineThread[]>>()

  for (const t of sorted) {
    const d = parseTs(threadRecency(t), nowMs)
    const dayKey = localDayKey(d)
    if (dayKey === todayKey) {
      today.push(t)
      continue
    }
    if (dayKey === yesterdayKey) {
      yesterday.push(t)
      continue
    }
    const monthKey = localMonthKey(d)
    let days = monthMap.get(monthKey)
    if (!days) {
      days = new Map()
      monthMap.set(monthKey, days)
    }
    const list = days.get(dayKey) || []
    list.push(t)
    days.set(dayKey, list)
  }

  const months: MonthGroup[] = [...monthMap.entries()]
    .sort((a, b) => (a[0] < b[0] ? 1 : a[0] > b[0] ? -1 : 0))
    .map(([monthKey, daysMap]) => {
      const days: DayGroup[] = [...daysMap.entries()]
        .sort((a, b) => (a[0] < b[0] ? 1 : a[0] > b[0] ? -1 : 0))
        .map(([dayKey, dayThreads]) => ({
          dayKey,
          label: dayKey.slice(5), // MM-DD
          threads: dayThreads,
        }))
      const count = days.reduce((n, d) => n + d.threads.length, 0)
      return { monthKey, label: monthKey, days, count }
    })

  return { today, yesterday, months }
}

/** Collect all thread ids under a month (for group-header multi-select). */
export function threadIdsInMonth(month: MonthGroup): string[] {
  return month.days.flatMap((d) => d.threads.map((t) => t.id))
}

export function threadIdsInDay(day: DayGroup): string[] {
  return day.threads.map((t) => t.id)
}

/** A lone marker must not expand folded calendar groups or hidden workers. */
export function threadListQuery(input: string): string {
  const value = input.trim()
  return value === "#" ? "" : value
}

/**
 * Keep caller scope (project / trash / worker visibility) and recency within
 * each group. Prioritize ID hits before the recent list takes its first 30.
 */
export function filterThreadsByQuery<T extends TimelineThread>(
  threads: T[],
  query: string,
  parents?: ReadonlyMap<string, TimelineThread>,
): T[] {
  const { idMatches, remaining } = partitionThreadQuery(threads, query, parents)
  return idMatches.length ? idMatches.concat(remaining) : remaining
}

/** Calendar and topic grouping must never reorder ID hits with text references. */
export function partitionThreadQuery<T extends TimelineThread>(
  threads: T[],
  query: string,
  parents?: ReadonlyMap<string, TimelineThread>,
): { idMatches: T[]; remaining: T[] } {
  const raw = threadListQuery(query)
  const key = raw.replace(/^#/, "")
  if (!key) return { idMatches: [], remaining: threads }
  const q = key.toLowerCase()
  // Match desktop ThreadLookup, including case-distinct imported IDs.
  const validId = /^[a-zA-Z0-9_-]{1,64}$/.test(key)
  const allowPrefix = validId && (raw.startsWith("#") || key.length >= 4)
  const exact: T[] = [], folded: T[] = [], prefixes: T[] = [], text: T[] = []
  for (const t of threads) {
    const id = (t.id || "").toLowerCase()
    if (validId && t.id === key) exact.push(t)
    else if (validId && id === q) folded.push(t)
    else if (allowPrefix && id.startsWith(q)) prefixes.push(t)
    else if (
      t.alias?.toLowerCase().includes(q) ||
      t.first_user_preview?.toLowerCase().includes(q) ||
      t.digest?.tldr?.toLowerCase().includes(q) ||
      t.digest?.bullets?.join(" ").toLowerCase().includes(q) ||
      t.acp_list?.goal_preview?.toLowerCase().includes(q) ||
      threadTags(t).join(" ").includes(q) ||
      (parents && workerBelongTitle(t, parents.get(t.parent_thread_id || "")).toLowerCase().includes(q))
    ) text.push(t)
  }
  // The host may send pinned rows first. Break ID ties by the same activity date as Recent.
  const newest = (a: T, b: T) => threadRecency(b).localeCompare(threadRecency(a))
  return { idMatches: exact.concat(folded.sort(newest), prefixes.sort(newest)), remaining: text }
}

/** Display only. The server's original, case-sensitive id is used for copying and opening. */
export function formatThreadIdBadge(id: string | null | undefined): string {
  const short = id?.trim().replace(/^#/, "").slice(0, 8)
  return short ? `#${short}` : ""
}

/** Relative Chinese time for list rows. */
export function formatRelativeTime(iso: string | undefined, now: Date = new Date()): string {
  if (!iso) return ""
  const t = Date.parse(iso)
  if (Number.isNaN(t)) return ""
  const diff = Math.max(0, now.getTime() - t)
  const sec = Math.floor(diff / 1000)
  if (sec < 60) return "刚刚"
  const min = Math.floor(sec / 60)
  if (min < 60) return `${min}分钟前`
  const hr = Math.floor(min / 60)
  if (hr < 24) return `${hr}小时前`
  const day = Math.floor(hr / 24)
  if (day < 30) return `${day}天前`
  const month = Math.floor(day / 30)
  if (month < 12) return `${month}个月前`
  return `${Math.floor(month / 12)}年前`
}

export function displayThreadTitle(t: TimelineThread): string {
  const alias = (t.alias || "").trim()
  const id = String(t.id || "").trim()
  if (alias && alias !== id && alias !== `#${id}`) return alias
  // Missing enrichment (old companion) → keep 「未命名」, do not guess.
  if (t.message_count === 0) return "空会话"
  if (t.acp_list) return "编程接力"
  if (typeof t.user_message_count === "number" && t.user_message_count === 0 && (t.message_count ?? 0) > 0) {
    return "无用户消息"
  }
  const preview = (t.first_user_preview || "").trim()
  if (preview) {
    const fromUser = aliasFromFirstUserText(preview, 24)
    if (fromUser) return fromUser
  }
  return "未命名"
}

export function acpOutcomeChip(t: TimelineThread): "完成" | "部分" | "失败" | null {
  const o = t.acp_list?.outcome
  if (o === "ok") return "完成"
  if (o === "partial") return "部分"
  if (o === "fail" || o === "cancelled") return "失败"
  return null
}

/** One evidence line: tldr > unused preview > goal / first-party ACP template. */
export function displayThreadEvidence(t: TimelineThread): string | null {
  const tldr = displayDigestTldr(t)
  if (tldr) return tldr
  const preview = (t.first_user_preview || "").trim()
  const title = displayThreadTitle(t)
  if (preview && preview !== title && !title.startsWith(preview.slice(0, 8))) {
    return preview
  }
  const goal = (t.acp_list?.goal_preview || "").replace(/\s+/g, " ").trim()
  if (goal) return goal.length > 40 ? goal.slice(0, 40).trimEnd() + "…" : goal
  if (t.acp_list) {
    const chip = acpOutcomeChip(t)
    const agent = (t.acp_list.agent_id || "").trim()
    if (agent && chip) return `编程接力 · ${agent} · ${chip}`
    if (chip) return `编程接力 · ${chip}`
  }
  return preview && preview !== title ? preview : null
}

export function formatClockTime(iso: string | undefined, now: Date = new Date()): string {
  if (!iso) return ""
  const t = Date.parse(iso)
  if (Number.isNaN(t)) return ""
  const d = new Date(t)
  const hh = String(d.getHours()).padStart(2, "0")
  const mm = String(d.getMinutes()).padStart(2, "0")
  if (localDayKey(d) === localDayKey(now)) return `今天 ${hh}:${mm}`
  const mo = String(d.getMonth() + 1).padStart(2, "0")
  const day = String(d.getDate()).padStart(2, "0")
  return `${mo}-${day} ${hh}:${mm}`
}

export function formatThreadListTime(
  t: TimelineThread,
  now: Date,
  aliasDupCount: Map<string, number>,
): string {
  const alias = (t.alias || "").trim()
  const iso = threadRecency(t)
  if (alias && (aliasDupCount.get(alias) || 0) >= 2) {
    return formatClockTime(iso, now)
  }
  return formatRelativeTime(iso, now)
}

export function countAliases(threads: TimelineThread[]): Map<string, number> {
  const m = new Map<string, number>()
  for (const t of threads) {
    const a = (t.alias || "").trim()
    if (!a) continue
    m.set(a, (m.get(a) || 0) + 1)
  }
  return m
}

/**
 * Rule-based title from first user message (P0.5 — no LLM).
 * Collapse whitespace, strip leading markdown noise, cap length.
 */
export function aliasFromFirstUserText(text: string, maxLen = 40): string {
  let s = String(text || "")
    .replace(/\s+/g, " ")
    .trim()
  // strip common chat prefixes
  s = s.replace(/^(请|帮我|麻烦|请问)[，,\s]*/u, "")
  if (!s) return ""
  if (s.length > maxLen) {
    // prefer break at punctuation/space near end
    const cut = s.slice(0, maxLen)
    const m = cut.match(/^(.+?)[\s，。、；;,.!?…]+[^\s，。、；;,.!?…]*$/)
    s = (m?.[1] || cut).trim()
    if (s.length < 8) s = cut.trim()
    if (!s.endsWith("…") && text.trim().length > s.length) s += "…"
  }
  return s.slice(0, maxLen + 1)
}

export function roleBadge(role: string | undefined): string | null {
  if (role === "worker") return "子任务"
  if (role === "orchestrator") return "编排"
  return null
}

export function isFleetWorkerThread(t: { agent_role?: string } | null | undefined): boolean {
  return t?.agent_role === "worker"
}

export type ConversationEnumCtx = {
  viewIds: ReadonlySet<string>
  activeThreadId?: string | null
  searching?: boolean
}

/** Hide a worker row in conversation enumerations (list / recent / @). */
export function shouldHideInConversationEnum(
  t: TimelineThread,
  ctx: ConversationEnumCtx,
): boolean {
  if (!isFleetWorkerThread(t)) return false
  if (ctx.searching) return false
  if (t.id && t.id === ctx.activeThreadId) return false
  const userMsgs = typeof t.user_message_count === "number" ? t.user_message_count : 0
  if (userMsgs > 1) return false
  const parentId = typeof t.parent_thread_id === "string" ? t.parent_thread_id.trim() : ""
  if (!parentId) return false
  if (!ctx.viewIds.has(parentId)) return false
  return true
}

export function filterConversationEnum<T extends TimelineThread>(
  threads: T[],
  opts: { activeThreadId?: string | null; query?: string; excludeId?: string | null },
): T[] {
  const list = Array.isArray(threads) ? threads : []
  const searching = Boolean(opts.query && opts.query.trim())
  const viewIds = new Set(list.map((t) => t.id))
  // excludeId is a result filter only — never drop it from viewIds first (#515 B2).
  const excludeId = opts.excludeId || null
  return list.filter((t) => {
    if (excludeId && t.id === excludeId) return false
    return !shouldHideInConversationEnum(t, {
      viewIds,
      activeThreadId: opts.activeThreadId,
      searching,
    })
  })
}

export function childWorkerCountsByParent(
  threads: ReadonlyArray<TimelineThread>,
): Map<string, number> {
  const counts = new Map<string, number>()
  for (const t of threads) {
    if (!isFleetWorkerThread(t)) continue
    const parentId = typeof t.parent_thread_id === "string" ? t.parent_thread_id : ""
    if (!parentId) continue
    counts.set(parentId, (counts.get(parentId) || 0) + 1)
  }
  return counts
}

export function childWorkerCount(
  parentId: string,
  threads: ReadonlyArray<TimelineThread>,
): number {
  if (!parentId) return 0
  return childWorkerCountsByParent(threads).get(parentId) || 0
}

export function workerBelongTitle(t: TimelineThread, parent?: TimelineThread | null): string {
  if (!isFleetWorkerThread(t)) return displayThreadTitle(t)
  const own = (t.worker_role_label || "").trim() || displayThreadTitle(t)
  if (!parent) return `子任务 · ${own}`
  return `子任务 · ${own} · 属于「${displayThreadTitle(parent)}」`
}

/** Checkbox tri-state for group headers. */
export type CheckState = "none" | "some" | "all"

export function selectionState(ids: string[], selected: Set<string>): CheckState {
  if (ids.length === 0) return "none"
  let n = 0
  for (const id of ids) if (selected.has(id)) n++
  if (n === 0) return "none"
  if (n === ids.length) return "all"
  return "some"
}

export function toggleGroupSelection(
  ids: string[],
  selected: Set<string>,
  /** When true, only these ids may be selected (e.g. non-busy). */
  selectable?: Set<string> | null,
): Set<string> {
  const eligible = selectable
    ? ids.filter((id) => selectable.has(id))
    : ids
  const next = new Set(selected)
  const state = selectionState(eligible, selected)
  if (state === "all") {
    for (const id of eligible) next.delete(id)
  } else {
    for (const id of eligible) next.add(id)
  }
  return next
}

/** Select-all / clear-all for the currently visible selectable set. */
export function toggleSelectAll(
  selected: Set<string>,
  selectableIds: Iterable<string>,
): Set<string> {
  return toggleGroupSelection([...selectableIds], selected)
}

/** Idempotent 全选 — never toggle. Safe under Strict Mode double-updaters. */
export function selectAllIds(selectableIds: Iterable<string>): Set<string> {
  return new Set(selectableIds)
}

export function allSelectableSelected(
  selected: Set<string>,
  selectableIds: Iterable<string>,
): boolean {
  const ids = [...selectableIds]
  return ids.length > 0 && selectionState(ids, selected) === "all"
}

/** Build tag → threadIds index for Tags view (P1). */
export function buildTagIndex(
  threads: TimelineThread[],
): Map<string, TimelineThread[]> {
  const map = new Map<string, TimelineThread[]>()
  for (const t of threads) {
    const tags = threadTags(t)
    if (!tags || tags.length === 0) {
      const list = map.get("__untagged__") || []
      list.push(t)
      map.set("__untagged__", list)
      continue
    }
    for (const tag of tags) {
      const k = tag.toLowerCase()
      const list = map.get(k) || []
      list.push(t)
      map.set(k, list)
    }
  }
  return map
}

// ─── Wave A: untagged batch extract helpers (GAP-11..15 / S1–S5) ───────────

/** Max threads per extract_digest request (companion hard cap). */
export const EXTRACT_DIGEST_MAX = 20

/** Tag cloud: show this many pills before 「更多」 fold (A-5). Count-fold only — no height clip. */
export const TAG_CLOUD_MAX_VISIBLE = 16

/**
 * Untagged for batch extract (S1/GAP-11):
 * `!digest || tags.length === 0`. Non-empty non-stale tags are out of batch.
 * (Stale-with-tags is not "untagged" — leave for per-row / multi-select.)
 */
export function isUntaggedForExtract(t: TimelineThread): boolean {
  if (!t.digest) return true
  const tags = t.digest.tags
  return !tags || tags.length === 0
}

/**
 * Empty-tags digests must re-extract with force:true (S1).
 * No-digest threads extract without force (handler has nothing to skip).
 */
export function shouldForceDigestExtract(t: TimelineThread): boolean {
  if (!t.digest) return false
  const tags = t.digest.tags
  return !tags || tags.length === 0
}

export type SelectUntaggedForExtractOpts = {
  /** Cap (default EXTRACT_DIGEST_MAX = 20). */
  max?: number
  /** Busy thread ids — skipped (S3/GAP-13). */
  busyIds?: Set<string> | Record<string, boolean | undefined>
  /**
   * Default true: exclude agent_role === "worker" (S2/GAP-12).
   * Orchestrator and normal are included.
   */
  excludeWorkers?: boolean
}

export type UntaggedExtractSelection = {
  ids: string[]
  /**
   * True when batch needs force:true.
   * Untagged batches always force when non-empty so empty-tags digests re-run (S1);
   * no-digest-only batches also send force:true (harmless on companion).
   */
  force: boolean
}

function isBusyId(
  id: string,
  busyIds?: Set<string> | Record<string, boolean | undefined>,
): boolean {
  if (!busyIds) return false
  if (busyIds instanceof Set) return busyIds.has(id)
  return !!busyIds[id]
}

/**
 * Select up to `max` untagged threads for 「为未标注提取要点」.
 * Skips busy + worker (default); force:true for any non-empty selection (S1).
 * Empty result → UI disables CTA/menu (S3); caller must not send empty batch.
 */
export function selectUntaggedForExtract(
  threads: TimelineThread[],
  opts: SelectUntaggedForExtractOpts = {},
): UntaggedExtractSelection {
  const max = opts.max ?? EXTRACT_DIGEST_MAX
  const excludeWorkers = opts.excludeWorkers !== false
  const ids: string[] = []

  for (const t of threads) {
    if (ids.length >= max) break
    if (!t?.id) continue
    if (excludeWorkers && t.agent_role === "worker") continue
    if (isBusyId(t.id, opts.busyIds)) continue
    if (!isUntaggedForExtract(t)) continue
    ids.push(t.id)
  }

  return { ids, force: ids.length > 0 }
}

/**
 * Whether a multi-select / per-row extract batch should send force:true.
 * True if any target has an empty-tags digest (S1 empty-tags path).
 */
export function batchNeedsForceExtract(
  threads: TimelineThread[],
  ids: string[],
): boolean {
  if (ids.length === 0) return false
  const byId = new Map(threads.map((t) => [t.id, t]))
  for (const id of ids) {
    const t = byId.get(id)
    if (t && shouldForceDigestExtract(t)) return true
  }
  return false
}

/** Collapse tag keys for cloud UI (A-5). */
export function collapseTagKeys(
  keys: string[],
  expanded: boolean,
  maxVisible: number = TAG_CLOUD_MAX_VISIBLE,
): { visible: string[]; hiddenCount: number } {
  if (expanded || keys.length <= maxVisible) {
    return { visible: keys, hiddenCount: 0 }
  }
  return {
    visible: keys.slice(0, maxVisible),
    hiddenCount: keys.length - maxVisible,
  }
}

/** One-line tldr for list rows (A-3); empty → null. */
export function displayDigestTldr(
  t: TimelineThread,
  maxLen = 120,
): string | null {
  const raw = (t.digest?.tldr || "").replace(/\s+/g, " ").trim()
  if (!raw) return null
  if (raw.length <= maxLen) return raw
  return raw.slice(0, maxLen).trimEnd() + "…"
}

// ─── Wave B: lazy digest quota + idle candidates ───────────────────────────

export const LS_DIGEST_QUOTA = "cmspark.threadDigest.quota"

export type DigestQuotaState = { day: string; count: number }

/** Local calendar day key for quota (YYYY-MM-DD). */
export function digestQuotaDayKey(now: Date = new Date()): string {
  return localDayKey(now)
}

export function parseDigestQuota(raw: string | null, now: Date = new Date()): DigestQuotaState {
  const day = digestQuotaDayKey(now)
  if (!raw) return { day, count: 0 }
  try {
    const o = JSON.parse(raw)
    if (o && typeof o === "object" && o.day === day && typeof o.count === "number") {
      return { day, count: Math.max(0, Math.floor(o.count)) }
    }
  } catch {
    /* ignore */
  }
  return { day, count: 0 }
}

export function remainingDigestQuota(
  state: DigestQuotaState,
  maxPerDay: number,
): number {
  const cap = Math.max(0, Math.floor(maxPerDay))
  return Math.max(0, cap - state.count)
}

/**
 * Candidates for lazy extract (Wave B-2): untagged (or empty tags) OR digest.stale,
 * idle for on_idle_hours, skip busy/worker. Cap by max.
 */
export function selectLazyDigestCandidates(
  threads: TimelineThread[],
  opts: {
    now?: Date
    onIdleHours?: number
    max?: number
    busyIds?: Set<string> | Record<string, boolean | undefined>
    excludeWorkers?: boolean
  } = {},
): UntaggedExtractSelection {
  const now = opts.now || new Date()
  const idleMs = Math.max(0, (opts.onIdleHours ?? 24) * 3600_000)
  const max = opts.max ?? EXTRACT_DIGEST_MAX
  const excludeWorkers = opts.excludeWorkers !== false
  const ids: string[] = []

  for (const t of threads) {
    if (ids.length >= max) break
    if (!t?.id) continue
    if (excludeWorkers && t.agent_role === "worker") continue
    if (isBusyId(t.id, opts.busyIds)) continue
    const updated = t.updated_at || t.created_at
    if (updated) {
      const ts = new Date(updated).getTime()
      if (Number.isFinite(ts) && now.getTime() - ts < idleMs) continue
    }
    const untagged = isUntaggedForExtract(t)
    const stale = !!t.digest?.stale
    if (!untagged && !stale) continue
    ids.push(t.id)
  }
  // Non-empty lazy batch always force:true (empty-tags / stale re-extract).
  return { ids, force: ids.length > 0 }
}

/** Show digest stale badge: tags/topics always; time view only non-today (B-3). */
export function showDigestStaleBadge(
  t: TimelineThread,
  view: "time" | "tags" | "topics" | "ai",
  now: Date = new Date(),
): boolean {
  if (!t.digest?.stale) return false
  if (view === "tags" || view === "topics") return true
  const updated = t.updated_at || t.created_at
  if (!updated) return true
  try {
    return localDayKey(new Date(updated)) !== localDayKey(now)
  } catch {
    return true
  }
}
