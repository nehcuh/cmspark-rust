/** Pure Settings copy + Save-guard helpers for llm.context_window (B0 / #268). */

import type { ConnectionState } from "../types"

const TINY = 16000
const FLOOR = 128000
const HUGE = 1_000_000

export function contextWindowHelpText(disk: number): string {
  const n = Number.isFinite(disk) ? disk : NaN
  if (!Number.isFinite(n) || n <= 0 || n < TINY) {
    const shown = Number.isFinite(n) ? String(n) : String(disk)
    return `当前 ${shown} 过小，本轮按 ${FLOOR} 生效，未改配置文件`
  }
  if (n >= HUGE) {
    return `当前 ${n} 极大，自动压缩几乎不触发`
  }
  return "新默认 512000 是 Agent 工作预算；请按模型真实上限填写。填太大则压缩来不及挡供应商 400。"
}

/**
 * Banner branch for the compaction notice (F-UX4/F-S6). `shrunk` is tri-state:
 * companion ≥0.5.8 reports true/false; older companions omit the field entirely,
 * so under version skew the extension cannot tell shrink-only from prompt-mode
 * and must render honest copy instead of guessing.
 */
export type CompactBannerKind = "shrink" | "unknown" | "prompt" | "dropped" | "none"

export function compactBannerKind(
  compacted: { droppedCount: number; shrunk?: boolean } | null | undefined,
): CompactBannerKind {
  if (!compacted) return "none"
  if (compacted.droppedCount === 0) {
    if (compacted.shrunk === true) return "shrink"
    if (compacted.shrunk === false) return "prompt"
    return "unknown"
  }
  return "dropped"
}

export function settingsSaveDisabled(hydratedFromCompanion: boolean): boolean {
  return !hydratedFromCompanion
}

export function settingsSaveDisabledTitle(hydratedFromCompanion: boolean): string | undefined {
  return hydratedFromCompanion ? undefined : "等待 Companion 配置同步后再保存"
}

/**
 * What the settings footer says about the Companion's configuration revision (#865). A Companion
 * that is connected but sends no revision is an old one. While the Companion is not connected
 * there is nothing to upgrade, so the footer says that the draft is kept instead.
 */
export function settingsRevisionNotice(state: {
  configEpochInvalid: boolean
  configRevision: string | null
  connectionState: ConnectionState
}): { tone: "alert" | "status"; text: string } | null {
  if (state.configEpochInvalid) return { tone: "alert", text: "配置版本无法确认，请重新连接 Companion；草稿已保留。" }
  if (state.configRevision) return null
  if (state.connectionState === "connected") return { tone: "status", text: "当前 Companion 未提供配置版本，请升级后保存草稿。" }
  return { tone: "status", text: "尚未连接到 Companion，草稿已保留，连接后才能保存。" }
}
