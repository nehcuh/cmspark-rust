// SW-side mirror of computer task + pending security confirms for Cockpit hydrate.
// Cockpit is a separate React tree; mid-open must not show empty TaskDock / no abort.
// Spec must-fix: dual-surface rehydrate (P0+P1 impl review Q2).

import { reduceComputerTaskEvent } from "../sidepanel/utils/computer-utils"
import { browserReviewLabel } from "../shared/browser-inline-review"
import { workspaceSenderAllowed } from "./workspace-sender"
import type {
  ComputerTaskEventView,
  ComputerTaskState,
  SecurityConfirmationRequest,
} from "../sidepanel/types"

// reduceComputerTaskEvent import — computer-utils doesn't need chrome.
// Types only from sidepanel.

let computerTask: ComputerTaskState | null = null
const pendingConfirms = new Map<string, SecurityConfirmationRequest>()
let selectedImage: SecurityConfirmationRequest | undefined

export function noteComputerTaskEvent(msg: Record<string, unknown>): void {
  if (typeof msg.taskId !== "string" || typeof msg.event !== "string") return
  computerTask = reduceComputerTaskEvent(computerTask, msg as unknown as ComputerTaskEventView)
  // Drop finished tasks after linger window is panel's job; keep for hydrate so
  // reopen still shows terminal state briefly. Clear when a new started replaces.
  if (computerTask?.status === "finished") {
    // keep until next started (reducer replaces on started)
  }
}

export function noteSecurityConfirmationRequest(msg: Record<string, unknown>): void {
  const id = msg.confirmation_id
  if (typeof id !== "string" || !id) return
  // Store a shallow copy of the request-shaped fields the UI needs
  pendingConfirms.set(id, msg as unknown as SecurityConfirmationRequest)
}

/** Navigation only. Reuse the live request, never a preview, challenge or
 * approval supplied by the opener. An expired/replaced request cannot focus. */
export function selectCockpitImage(id: unknown): (() => boolean) | undefined {
  if (typeof id !== "string") return
  const request = pendingConfirms.get(id)
  if (!request || request.require_image_review !== true || !request.native_preview ||
      !request.nonce_challenge || !["screenshot", "analyze_image"].includes(request.tool_name)) return
  selectedImage = request
  return () => selectedImage === request && pendingConfirms.get(id) === request
}

/** Challenges and image reviews must never be exposed in broadcasts. */
export function cockpitOnly(request: Partial<SecurityConfirmationRequest>) {
  return !!request.nonce_challenge || request.require_image_review === true || !!request.native_preview || request.browser_inline_review === true
}

export function isReviewWorkspace(sender?: chrome.runtime.MessageSender) {
  if (!sender || !workspaceSenderAllowed(sender, chrome.runtime.id)) return false
  if (sender.documentId) return sender.documentLifecycle == null || sender.documentLifecycle === "active"
  // Chrome 143's native sidePanel has an extension origin but no tab, frame,
  // document ID or lifecycle. Accept only this exact Chrome-supplied shape.
  // An ordinary tab, workspace page or content script cannot use this path.
  return sender.url === chrome.runtime.getURL("sidepanel.html") &&
    sender.origin === "chrome-extension://" + chrome.runtime.id &&
    sender.tab === undefined && sender.frameId === undefined &&
    sender.documentId === undefined && sender.documentLifecycle === undefined
}

/** Only a request explicitly enabled for inline review may leave the Cockpit
 * through a direct reply. Keep the panel in arrival order, even when the
 * user selected a particular image for review in a different window. */
export function workspaceReviews() {
  return Array.from(pendingConfirms.values(), q => browserReviewLabel(q) ? q : confirmationNotice(q))
}

export function confirmationNotice(request: SecurityConfirmationRequest) {
  if (!cockpitOnly(request)) return request
  const { confirmation_id, tool_name, thread_id, worker_id, risk_level, requested_at, timeout_ms } = request
  return { type:"security.confirmation.request", cockpit_only:true, confirmation_id, tool_name,
    ...(browserReviewLabel(request) ? { browser_inline_review:true } : {}),
    ...(request.browser_task_window === true ? {browser_task_window:true} : {}),
    thread_id, worker_id, risk_level, requested_at, timeout_ms }
}

export function noteSecurityConfirmationGone(confirmationId: unknown): void {
  if (typeof confirmationId === "string") {
    pendingConfirms.delete(confirmationId)
    if (selectedImage?.confirmation_id === confirmationId) selectedImage = undefined
  }
}

export function getHydrateSnapshot(): {
  computerTask: ComputerTaskState | null
  pendingConfirmations: SecurityConfirmationRequest[]
} {
  const pendingConfirmations = Array.from(pendingConfirms.values())
  // The Cockpit renders the first item. Preserve every other pending request
  // in arrival order and leave the underlying queue untouched.
  if (selectedImage) {
    const index = pendingConfirmations.indexOf(selectedImage)
    if (index > 0) pendingConfirmations.unshift(...pendingConfirmations.splice(index, 1))
  }
  return {
    computerTask,
    pendingConfirmations,
  }
}

/** Clear transient task/confirmation mirror when Companion WS disconnects. */
export function clearMirrorOnDisconnect(): void {
  computerTask = null
  pendingConfirms.clear()
  selectedImage = undefined
}

/** Test helper */
export function _resetMirrorForTests(): void {
  clearMirrorOnDisconnect()
}
