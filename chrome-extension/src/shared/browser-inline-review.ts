import type { SecurityConfirmationRequest } from "../sidepanel/types"

const readTools = new Map([
  ["list_tabs", "查看标签页列表"],
  ["get_page_text", "读取网页正文"],
  ["get_visible_page_structure", "查看页面结构"],
  ["get_interactive_snapshot", "查看可交互元素"],
  ["get_element_info", "读取元素信息"],
  ["wait_for", "等待页面变化"],
  ["scroll", "滚动网页"],
  ["scroll_to", "滚动网页"],
])

const pageReads = new Set([
  "get_page_text", "get_visible_page_structure", "get_interactive_snapshot", "get_element_info", "wait_for",
])

/** The current request, never the UI or a saved preference, sets the scope. */
export function canOfferTaskPageReads(q: SecurityConfirmationRequest): boolean {
  const tab = q.browser_page_tab_id
  return q.browser_page_read_offer === true && typeof tab === "number" && Number.isSafeInteger(tab) && tab > 0 &&
    (q.tab_id === undefined || q.tab_id === tab) && pageReads.has(q.tool_name) && !!browserReviewLabel(q)
}

// The native host must opt in per request. Neither the tool name alone nor a
// lower risk score is enough to replace a manual challenge with a click.
export function browserReviewLabel(q?: Partial<SecurityConfirmationRequest>): string | undefined {
  if (q?.browser_inline_review !== true || q.cockpit_only || !q.tool_name ||
      q.risk_category !== "browser" ||
      q.risk_level !== "medium" || q.risk_score !== 35 || q.auto_confirm_eligible !== false ||
      q.atomic_stop !== true || !q.thread_id || q.thread_id !== q.worker_id || !q.confirmation_id ||
      !Array.isArray(q.dangerous_apis) || q.dangerous_apis.length !== 1 || q.dangerous_apis[0] !== q.tool_name ||
      typeof q.nonce_challenge !== "string" || !/^[A-F0-9]{6}$/.test(q.nonce_challenge) ||
      typeof q.browser_receiver !== "string" || !q.browser_receiver.trim() ||
      typeof q.full_preview !== "string" || !q.full_preview.trim() || q.code_preview !== q.full_preview ||
      q.requires_takeover || q.native_preview || q.preview_image || q.require_image_review || q.preview_caption || q.preview_unavailable_reason ||
      q.expert_team || q.orchestrator_run_id || q.parent_thread_id || q.offer_enterprise_session_trust ||
      q.relevant_domains?.length || q.relevant_apps?.length) return
  if (q.tool_name === "create_tab" && q.browser_task_window === true && q.browser_requested_url === true &&
      q.action_class === "NavigationNewUrl" && typeof q.display_url === "string" && /^https?:\/\//i.test(q.display_url)) {
    return "在任务窗口打开指定网址"
  }
  if (q.action_class === "ScrollAndRead" && !q.browser_requested_url) return readTools.get(q.tool_name)
}
