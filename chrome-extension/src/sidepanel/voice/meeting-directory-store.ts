import { recordingStore, type ScreenRecording } from "./workbench-recording-store"

type Request = (message: Record<string, unknown>, timeoutMs?: number) => Promise<any>
const block = 1024 * 1024

function bytesToBase64(bytes: Uint8Array): string {
  let binary = ""
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000))
  }
  return btoa(binary)
}

function hasIndexedDb(): boolean {
  return typeof indexedDB !== "undefined"
}

/**
 * Writes the meeting WebM into the companion meeting directory while keeping a
 * lightweight `storage: "directory"` owner row in IndexedDB so local frame
 * sampling (`saveMeetingFrame` / `listMeetingFrames` / `readMeetingFrame`) and
 * meeting deletion (`removeMeetingRecordings`) remain bound to the recording.
 */
export function meetingDirectoryStore(
  request: Request,
  meetingId: string,
  captureId: string,
  frameOwners: Pick<typeof recordingStore, "save" | "remove"> = recordingStore,
) {
  let bytes = 0
  let verifies = false
  const matched = (reply: any) => reply?.v === 1 && reply.id === meetingId && reply.capture_id === captureId
  async function send(message: Record<string, unknown>) {
    const reply = await request({ ...message, id: meetingId, capture_id: captureId }, 20_000)
    if (reply?.type === "meeting.error" || reply?.type === "error") throw new Error(reply.error || reply.code || "视频写入失败")
    return reply
  }
  // A long recording can take longer than a single RPC to decode. The
  // native host only accepts an identical finish request during verification.
  // Never report a completed row on a progress or unrelated response.
  async function finish(row: ScreenRecording) {
    const partial = row.state !== "complete"
    const verify = verifies && !partial
    const frame = { type: "meeting.video.finish", offset: bytes, elapsed_ms: row.elapsedMs, partial,
      ...(verify ? { verification_contract: 1 } : {}) }
    const until = performance.now() + 245_000
    for (;;) {
      const reply = await send(frame)
      if (!verifies) {
        if (reply?.type === "meeting.video.verifying") throw new Error("无法确认录屏仍在校验")
        return
      }
      if (!matched(reply) || (verify && reply.verification_contract !== 1)) throw new Error("录屏校验回执不匹配")
      if (reply.type === "meeting.video.finished" && reply.partial === partial) return
      if (!verify || reply.type !== "meeting.video.verifying") throw new Error("未收到录屏校验结果")
      if (performance.now() >= until) throw new Error("录屏尚未完成校验，请在桌面会议档案中复核")
      await new Promise(resolve => setTimeout(resolve, 350))
    }
  }
  return {
    async save(row: ScreenRecording): Promise<undefined> {
      if (row.state === "open") {
        bytes = 0
        const reply = await send({ type: "meeting.video.open" })
        if (reply?.verification_contract !== undefined && reply.verification_contract !== 1) throw new Error("不支持当前录屏校验协议")
        verifies = reply?.verification_contract === 1
        if (verifies && (!matched(reply) || reply.type !== "meeting.video.opened")) throw new Error("录屏授权回执不匹配")
        if (hasIndexedDb()) {
          await frameOwners.save({ ...row, meetingId: row.meetingId ?? meetingId, chunks: 0, bytes: 0, storage: "directory" }).catch(() => undefined)
        }
        return undefined
      }
      let closed = row
      try {
        await finish(row)
      } catch (error) {
        closed = { ...row, state: "partial", detail: row.state === "partial" ? row.detail : "未确认录屏校验结果" }
        throw error
      } finally {
        if (hasIndexedDb()) {
          await frameOwners.save({ ...closed, meetingId: row.meetingId ?? meetingId, chunks: 0, bytes: 0, storage: "directory" }).catch(() => undefined)
        }
      }
      return undefined
    },
    async append(row: ScreenRecording, blob: Blob, elapsedMs: number) {
      const data = new Uint8Array(await blob.arrayBuffer())
      for (let pos = 0; pos < data.length; pos += block) {
        const slice = data.subarray(pos, pos + block)
        const reply = await send({ type: "meeting.video.append", offset: bytes, data: bytesToBase64(slice) })
        if (verifies && (!matched(reply) || reply.type !== "meeting.video.appended" || reply.offset !== bytes + slice.length)) {
          throw new Error("录屏分块回执不匹配")
        }
        bytes += slice.length
      }
      return { ...row, bytes, chunks: row.chunks + 1, elapsedMs }
    },
    async remove(id = captureId) {
      await send({ type: "meeting.video.discard" }).catch(() => undefined)
      if (id && hasIndexedDb()) {
        await frameOwners.remove(id).catch(() => undefined)
      }
    },
  }
}
