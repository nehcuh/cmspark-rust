export type ProjectDirectoryMigrationPhase =
  | "awaiting_copy_confirmation"
  | "copying"
  | "awaiting_switch_confirmation"
  | "switching"
  | "awaiting_trash_confirmation"
  | "trashing"
  | "recovery_required"
  | "complete"

export function projectDirectoryPhaseCopy(phase?: string | null): string {
  switch (phase) {
    case "awaiting_copy_confirmation": return "第 1/3 步 · 预检完成。当前默认目录在确认切换前保持不变；确认后只复制到目标卷暂存区，不切换、不删除。"
    case "copying": return "第 1/3 步 · 正在复制到目标卷暂存区。当前默认目录仍保持不变。"
    case "awaiting_switch_confirmation": return "第 2/3 步 · 副本已校验。确认后才合并不冲突的文件并切换默认目录；不覆盖目标原有文件。"
    case "switching": return "第 2/3 步 · 正在切换默认目录和显式线程。"
    case "awaiting_trash_confirmation": return "第 3/3 步 · 切换已完成。确认后才会把原目录移到系统回收站，不会永久删除。"
    case "trashing": return "第 3/3 步 · 正在把原目录移到系统回收站。"
    case "recovery_required": return "迁移已暂停 · 目录引用处于混合状态。已停止删除，需要人工核对后再继续。"
    case "complete": return "迁移完成。原目录已移入回收站。"
    default: return ""
  }
}

export function projectDirectoryConfirmAction(phase?: string | null): {
  stage: "copy" | "switch" | "trash"
  label: string
  retryLabel: string
} | null {
  if (phase === "awaiting_copy_confirmation") return { stage: "copy", label: "1/3 确认复制", retryLabel: "1/3 重试复制" }
  if (phase === "awaiting_switch_confirmation") return { stage: "switch", label: "2/3 确认切换", retryLabel: "2/3 重试切换" }
  if (phase === "awaiting_trash_confirmation") return { stage: "trash", label: "3/3 移入回收站", retryLabel: "3/3 重试移入回收站" }
  return null
}

export function projectDirectoryMigrationActive(phase?: string | null): boolean {
  return !!phase && phase !== "complete"
}

/**
 * Cancellation is offered only before the first confirmation and after a clean
 * preflight. A failed/partial copy records last_error and must be retried or
 * completed; the companion independently checks that staging is empty/missing.
 */
export function projectDirectoryCanCancel(phase?: string | null, lastError?: string | null): boolean {
  return phase === "awaiting_copy_confirmation" && (lastError === undefined || lastError === null)
}

export function projectDirectoryErrorMessage(error?: string | null, message?: string | null): string {
  if (message && message !== error) return message
  switch (error) {
    case "MIGRATION_ALREADY_ACTIVE":
      return "已有目录迁移尚未完成，当前默认目录在确认切换前保持不变。请先完成三步迁移，或取消尚未复制的预检后再重新选择目录。"
    case "MIGRATION_CANCEL_STALE":
      return "预检状态已变化，请刷新后重试；未删除任何文件。"
    case "MIGRATION_CANCEL_NOT_SAFE":
      return "仅允许取消尚未复制且没有错误的预检；未删除任何文件。"
    case "MIGRATION_STAGING_NOT_EMPTY":
      return "暂存区已有内容，不能取消预检；未删除任何文件。"
    case "PROJECT_DIRECTORY_PICK_CANCELLED":
      return "已取消选择目录。"
    case "CONFIG_REVISION_CONFLICT":
      return "设置已变化，请刷新后重试。"
    default:
      return error || "操作失败"
  }
}

export function projectDirectorySourceLabel(source?: string | null): string {
  if (source === "builtin") return "内置 ~/CMspark-project"
  if (source === "default") return "用户选择的目录"
  return "不可用"
}
