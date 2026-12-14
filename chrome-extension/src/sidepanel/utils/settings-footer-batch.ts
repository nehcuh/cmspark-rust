/**
 * Pure per-item receipt ledger for multi-item Settings footer saves (#798).
 *
 * Keeps every submitted lane's real terminal state distinct so partial success,
 * failure, timeout ("unknown"), disconnect, or skipped follow-ups never erase
 * earlier confirmations or hide retained drafts.
 */

export type FooterSaveLaneId =
  | "config"
  | "translation"
  | "profile"
  | "minutes"
  | "visual"
  | "computer"
  | "external"
  | "local"
  | "meeting"
  | "env"
  | "microphone"
  | "voicePrefs"
  | "engine"

export type FooterItemStatus = "pending" | "saved" | "failed" | "unknown" | "skipped"

export type FooterLaneOutcome = {
  status: "saved" | "failed" | "unknown"
  detail?: string
}

export type FooterBatchItem = {
  lane: FooterSaveLaneId
  label: string
  status: FooterItemStatus
  detail?: string
}

export type FooterBatchState = {
  id: string
  items: FooterBatchItem[]
}

export const FOOTER_LANE_LABELS: Record<FooterSaveLaneId, string> = {
  config: "对话与全局配置",
  translation: "翻译模型",
  profile: "文本模型配置",
  minutes: "会议纪要模型",
  visual: "会议视觉模型",
  computer: "本机视觉模型",
  external: "外部转写配置",
  local: "本机与界面设置",
  meeting: "会议转写设置",
  env: "环境变量",
  microphone: "麦克风设备",
  voicePrefs: "本机听写设置",
  engine: "听写引擎",
}

const UNKNOWN_DETAIL_RE = /(未知|超时|未确认|无法确认|无法核对|已断开)/

export function createFooterBatch(id: string, lanes: FooterSaveLaneId[]): FooterBatchState {
  const seen = new Set<FooterSaveLaneId>()
  const items: FooterBatchItem[] = []
  for (const lane of lanes) {
    if (seen.has(lane)) continue
    seen.add(lane)
    items.push({ lane, label: FOOTER_LANE_LABELS[lane], status: "pending" })
  }
  return { id, items }
}

export function setFooterBatchItem(
  batch: FooterBatchState | null,
  lane: FooterSaveLaneId,
  status: FooterItemStatus,
  detail?: string,
): FooterBatchState | null {
  if (!batch) return null
  let changed = false
  const items = batch.items.map(item => {
    if (item.lane !== lane) return item
    changed = true
    const cleanDetail = detail?.trim() || undefined
    return { ...item, status, detail: cleanDetail }
  })
  return changed ? { ...batch, items } : batch
}

export function skipRemainingFooterBatchItems(
  batch: FooterBatchState | null,
  detail = "前序项未确认，未提交，草稿已保留",
): FooterBatchState | null {
  if (!batch) return null
  let changed = false
  const cleanDetail = detail.trim() || undefined
  const items = batch.items.map(item => {
    if (item.status !== "pending") return item
    changed = true
    return { ...item, status: "skipped" as const, detail: cleanDetail }
  })
  return changed ? { ...batch, items } : batch
}

export function classifyFooterFailure(detail?: string): "failed" | "unknown" {
  if (detail && UNKNOWN_DETAIL_RE.test(detail)) return "unknown"
  return "failed"
}

export function resolveFooterBatchItemDisplay(
  item: FooterBatchItem,
  liveDetail?: string,
): { status: FooterItemStatus; detail?: string } {
  if (item.status !== "failed" && item.status !== "unknown") {
    return { status: item.status, detail: item.detail }
  }
  const detail = item.detail || liveDetail?.trim() || undefined
  if (item.status === "failed" && detail && classifyFooterFailure(detail) === "unknown") {
    return { status: "unknown", detail }
  }
  return { status: item.status, detail }
}

export function footerBatchHasIssue(
  batch: FooterBatchState | null,
  getLiveDetail?: (lane: FooterSaveLaneId) => string | undefined,
): boolean {
  if (!batch) return false
  return batch.items.some(item => {
    const { status } = resolveFooterBatchItemDisplay(item, getLiveDetail?.(item.lane))
    return status === "failed" || status === "unknown" || status === "skipped"
  })
}

export function footerItemStatusLabel(status: FooterItemStatus): string {
  switch (status) {
    case "pending":
      return "等待回执"
    case "saved":
      return "已保存"
    case "failed":
      return "未保存（草稿已保留）"
    case "unknown":
      return "结果未知（草稿已保留）"
    case "skipped":
      return "未提交（草稿已保留）"
  }
}
