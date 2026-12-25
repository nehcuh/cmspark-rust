// #258 tier-2 insert target (pure). Content script + panel share this.

export const PAGE_INSERT_FALLBACK_HINT = "已插入侧栏输入框"

export type InsertSource = "page" | "sidepanel"
export type InsertTarget = "page" | "composer"

export function isEditableTarget(
  el: { tagName?: string; isContentEditable?: boolean; readOnly?: boolean; disabled?: boolean } | null | undefined,
): boolean {
  if (!el) return false
  const tag = (el.tagName || "").toUpperCase()
  if (tag === "INPUT" || tag === "TEXTAREA") {
    // Reject read-only and disabled inputs so page PTT never admits an uneditable target (`R36-P0-02`).
    if (el.readOnly === true || el.disabled === true) return false
    return true
  }
  return el.isContentEditable === true
}

export function decideInsertTarget(opts: {
  source: InsertSource
  pageEditable: boolean
}): InsertTarget {
  if (opts.source === "page" && opts.pageEditable) return "page"
  return "composer"
}
