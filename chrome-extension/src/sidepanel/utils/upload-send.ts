// file.upload send-path pure helpers: F2 optimistic bubble construction and
// the F6 error-bubble decision. Pure functions — node:test, no React.

import type { Message } from "../types"
import { isFrameBudgetRefusal } from "../../background/ws-frame-budget"
import { newTempUserMessageId } from "../../utils/temp-message-id"

const PART_SIZE = 1024 * 1024
const MAX_UPLOAD_BYTES = 100 * 1024 * 1024
const MAX_WIRE_BYTES = Math.ceil(MAX_UPLOAD_BYTES / 3) * 4 + PART_SIZE

/** Pass large batches through the service worker without one large Chrome IPC message. */
export async function sendComposerUpload(
  message: {
    type: "file.upload"
    threadId: string
    fleet_after_run_id?: string
    files: Array<{ content: string }>
    clientMessageId?: string
    uploadId?: string
  } & Record<string, unknown>,
  send: (message: object) => Promise<{ ok?: boolean; unsupported?: boolean } | undefined>,
  opts?: { signal?: AbortSignal },
): Promise<{ ok?: boolean; aborted?: boolean } | undefined> {
  const signal = opts?.signal
  if (signal?.aborted) return { ok: false, aborted: true }
  const files = JSON.stringify(message.files)
  const bytes = new Blob([files]).size
  if (bytes <= 9 * PART_SIZE) {
    // Ordinary inline upload MUST NEVER carry `uploadId`: Rust treats any
    // `upload_id` field alongside `files` as a malformed multipart completion (`R19-P1-01`).
    const { uploadId: _inlineOmit, ...inlineMessage } = message
    try {
      const res = await send(inlineMessage)
      // Once the single upload frame was accepted (`ok: true`), NEVER convert it
      // into `{ aborted: true }` — the host already received the upload (`R36-P2-01`).
      if (res?.ok === true) return res
      return signal?.aborted ? { ok: false, aborted: true } : res
    } catch (err) {
      if (signal?.aborted) return { ok: false, aborted: true }
      throw err
    }
  }
  if (bytes > MAX_WIRE_BYTES) throw new Error("附件合计不得超过 100 MiB")
  const uploadId =
    typeof message.uploadId === "string" && message.uploadId
      ? message.uploadId
      : crypto.randomUUID()
  const clientId =
    typeof message.clientMessageId === "string" && message.clientMessageId
      ? message.clientMessageId
      : undefined
  const partCount = Math.ceil(files.length / PART_SIZE)
  for (let index = 0; index < partCount; index++) {
    // Stop transmitting further parts immediately once user aborts (`R35-P2-01`).
    if (signal?.aborted) return { ok: false, aborted: true }
    let response: { ok?: boolean; unsupported?: boolean } | undefined
    try {
      response = await send({
        type: "file.upload.part",
        ...(message.fleet_after_run_id && { fleet_after_run_id: message.fleet_after_run_id }),
        thread_id: message.threadId,
        upload_id: uploadId,
        ...(clientId ? { id: clientId, client_message_id: clientId } : {}),
        index,
        data: files.slice(index * PART_SIZE, (index + 1) * PART_SIZE),
      })
    } catch (err) {
      if (signal?.aborted) return { ok: false, aborted: true }
      throw err
    }
    if (signal?.aborted) return { ok: false, aborted: true }
    if (index === 0 && response?.unsupported) {
      if (bytes < 9.5 * PART_SIZE) {
        const { uploadId: _inlineOmit, ...inlineMessage } = message
        return send(inlineMessage)
      }
      throw new Error("当前桌面端版本不支持大附件，请更新后重试")
    }
    if (!response?.ok) throw new Error("附件传输中断，请重新选择后上传")
  }
  if (signal?.aborted) return { ok: false, aborted: true }
  try {
    const finalRes = await send({ ...message, files: undefined, uploadId, partCount })
    // Distinguish already-dispatched completion accepted by the host (`ok: true`)
    // from unsent/failed frames so `pendingUploads` stays intact for `file.uploaded` (`R36-P2-01`).
    if (finalRes?.ok === true) return finalRes
    return signal?.aborted ? { ok: false, aborted: true } : finalRes
  } catch (err) {
    if (signal?.aborted) return { ok: false, aborted: true }
    throw err
  }
}

/**
 * Optimistic upload bubble (F2). The bubble id IS the clientMessageId sent on
 * file.upload: a new companion's chat.user echo adopts the bubble by exact id;
 * an old companion (no echo) simply keeps it — the upload turn never vanishes
 * from the transcript.
 */
export function buildOptimisticUploadBubble(opts: {
  threadId: string
  userMessage: string
  fileNames: string[]
  privateMaterial?: boolean
  sourceTaints?: number
}): { clientMessageId: string; message: Message } {
  const clientMessageId = newTempUserMessageId(opts.threadId)
  const validTaints =
    typeof opts.sourceTaints === "number" &&
    Number.isSafeInteger(opts.sourceTaints) &&
    opts.sourceTaints > 0
      ? opts.sourceTaints
      : undefined
  const hasPrivate = opts.privateMaterial === true || validTaints !== undefined
  return {
    clientMessageId,
    message: {
      id: clientMessageId,
      thread_id: opts.threadId,
      role: "user",
      content: `${opts.userMessage}\n📎 ${opts.fileNames.join(", ")}`,
      created_at: new Date().toISOString(),
      // Carry exact draft provenance onto optimistic upload bubbles so editing
      // or regenerating a caption NEVER downgrades exact taint bits (e.g. mask 17 -> 4, `R52-P0-04`).
      ...(hasPrivate
        ? { private_material: true, ...(validTaints !== undefined ? { source_taints: validTaints } : {}) }
        : { private_material: false, source_taints: 0 }),
    },
  }
}

/**
 * Panel decision for a file.upload sendResponse (F6). "refused": SW rejected
 * the oversized frame and already broadcast file.upload_error with the correct
 * banner — the panel must not stack a second, misleading 「Companion 未连接」
 * bubble on top. "error": post the generic fallback bubble.
 */
export function uploadSendOutcome(
  swErr: string | null | undefined,
  response: unknown,
): "ok" | "refused" | "error" {
  if (isFrameBudgetRefusal(response)) return "refused"
  const ok = !!(response as { ok?: unknown } | null | undefined)?.ok
  // SW answered ok — lastError after a delivered sendResponse must not retract
  // a turn companion already accepted.
  if (ok) return "ok"
  // SW answered failure (offline / frame-budget / etc.) — it already
  // broadcast file.upload_error. Treat like refused so the panel does not
  // stack a second 「Companion 未连接」 bubble (F6 for the common drop).
  if (response && typeof response === "object") return "refused"
  return "error"
}

/** Restore caption only when the composer is still empty. */
export function nextComposerText(prev: string, restore: string): string {
  return prev.trim() ? prev : restore
}

/**
 * Panel ops after a failed file.upload send (post-#197 F2).
 * Always retract the optimistic user bubble — keep it only on sendOutcome === "ok".
 * "refused" still retracts but must not stack a second 「Companion 未连接」 bubble (F6).
 * Thread-switch: retract + mapBusy-off still apply; do not unlock the new thread.
 */
export type UploadSendFailureOp =
  | { op: "retract"; id: string }
  | { op: "busy_off"; threadId: string }
  | { op: "unlock_panel" }
  | { op: "restore_composer"; text: string }
  | { op: "error_bubble"; content: string }
  | { op: "background_error_notice"; threadId: string; content: string }

export function uploadSendFailureOps(opts: {
  clientMessageId: string
  uploadThreadId: string
  sendOutcome: "refused" | "error"
  swErr?: string | null
  applyToActivePanel: boolean
  composerText?: string
}): UploadSendFailureOp[] {
  const ops: UploadSendFailureOp[] = [{ op: "retract", id: opts.clientMessageId }]
  if (opts.uploadThreadId) ops.push({ op: "busy_off", threadId: opts.uploadThreadId })
  if (opts.composerText) ops.push({ op: "restore_composer", text: opts.composerText })
  if (!opts.applyToActivePanel) {
    // Background transport failures (e.g. SW rejection after thread switch) MUST
    // still enqueue a durable local notice for the originating thread without
    // unlocking the newly viewed thread (`R35-P2-02`).
    if (opts.sendOutcome === "error" && opts.uploadThreadId) {
      ops.push({
        op: "background_error_notice",
        threadId: opts.uploadThreadId,
        content: `\u274c ${opts.swErr || "桌面端未连接，无法上传文件"}`,
      })
    }
    return ops
  }
  ops.push({ op: "unlock_panel" })
  if (opts.sendOutcome === "refused") return ops
  ops.push({
    op: "error_bubble",
    content: `\u274c ${opts.swErr || "桌面端未连接，无法上传文件"}`,
  })
  return ops
}
