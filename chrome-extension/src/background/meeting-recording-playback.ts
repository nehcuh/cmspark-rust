import { workspaceSenderAllowed } from "./workspace-sender"

type Frame = Record<string, any>
const sliceBytes = 256 * 1024
const prefix = "meeting-playback-"
type Read = (frame: Frame, signal: AbortSignal) => Promise<Frame>

/** The player and service worker use the paired socket. File bytes never enter the panel broadcast. */
export function createRecordingReader(send: (frame: Frame) => boolean) {
  let generation = 0
  const pending = new Map<string, (reply?: Frame) => void>()
  const read: Read = (frame, signal) => new Promise((resolve, reject) => {
    if (signal.aborted) { reject(new Error("Playback cancelled")); return }
    const id = prefix + crypto.randomUUID()
    const cancel = () => finish()
    const timer = setTimeout(cancel, 15000)
    function finish(reply?: Frame) {
      clearTimeout(timer)
      pending.delete(id)
      signal.removeEventListener("abort", cancel)
      if (reply?.type === "meeting.recordings.read_result" && reply.meeting_id === frame.meeting_id &&
          reply.name === frame.name && reply.offset === frame.offset && reply.size === frame.size &&
          typeof reply.data === "string" && reply.data.length === 4 * Math.ceil(frame.length / 3)) resolve(reply)
      else reject(new Error("Recording unavailable"))
    }
    pending.set(id, finish)
    signal.addEventListener("abort", cancel, { once: true })
    try { if (!send({ ...frame, v: 1, type: "meeting.recordings.read", id })) finish() }
    catch { finish() }
  })
  return {
    open(): Read {
      const owner = generation
      return (frame, signal) => owner === generation ? read(frame, signal) : Promise.reject(new Error("Connection closed"))
    },
    receive(frame: Frame) {
      const ours = typeof frame.id === "string" && frame.id.startsWith(prefix)
      if (ours) pending.get(frame.id)?.(frame)
      return ours || frame.type === "meeting.recordings.read_result"
    },
    disconnect() {
      generation++
      for (const finish of pending.values()) finish()
    },
  }
}

export async function recordingResponse(request: Request, read: Read): Promise<Response> {
  if (request.method !== "GET" && request.method !== "HEAD") return new Response(null, { status: 405 })
  const params = new URL(request.url).searchParams
  const meeting_id = params.get("meeting"), name = params.get("file"), size = Number(params.get("size"))
  if (!meeting_id || !name || !Number.isSafeInteger(size) || size <= 44) return new Response(null, { status: 404 })
  const header = request.headers.get("Range")
  let start = 0, end = size - 1
  if (header !== null) {
    const range = /^bytes=(\d*)-(\d*)$/.exec(header)
    if (range?.[1]) { start = Number(range[1]); if (range[2]) end = Math.min(end, Number(range[2])) }
    else if (range?.[2]) start = Math.max(0, size - Number(range[2]))
    if (!range || !(range[1] || range[2]) || start > end) return new Response(null, { status: 416, headers: { "Content-Range": "bytes */" + size } })
  }
  const lifetime = new AbortController()
  const abort = () => lifetime.abort()
  request.signal.addEventListener("abort", abort, { once: true })
  const close = () => { request.signal.removeEventListener("abort", abort); abort() }
  if (request.signal.aborted) close()
  const slice = (offset: number, length: number) => read({ meeting_id, name, size, offset, length }, lifetime.signal)
  try {
    // Check ownership, size and availability before returning success, including HEAD.
    await slice(start, 0)
  } catch { close(); return new Response(null, { status: 404 }) }
  const headers = new Headers({
    "Content-Type": name.endsWith(".wav") ? "audio/wav" : name.endsWith(".mp4") ? "video/mp4" : "video/webm",
    "Content-Length": String(end - start + 1), "Accept-Ranges": "bytes", "Cache-Control": "no-store",
  })
  if (header) headers.set("Content-Range", `bytes ${start}-${end}/${size}`)
  if (request.method === "HEAD") { close(); return new Response(null, { status: header ? 206 : 200, headers }) }
  let cursor = start
  const stream = new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const length = Math.min(sliceBytes, end - cursor + 1)
        const reply = await slice(cursor, length)
        const raw = atob(reply.data)
        if (raw.length !== length) throw new Error("Incomplete recording")
        controller.enqueue(Uint8Array.from(raw, c => c.charCodeAt(0)))
        cursor += length
        if (cursor > end) { controller.close(); close() }
      } catch (error) { controller.error(error); close() }
    },
    cancel: close,
  })
  return new Response(stream, { status: header ? 206 : 200, headers })
}

type MediaFetch = {
  request: Request; clientId: string; respondWith(value: Promise<Response>): void
}
type Worker = {
  addEventListener(type: "fetch", fn: (event: MediaFetch) => void): void
  addEventListener(type: "activate", fn: (event: { waitUntil(value: Promise<void>): void }) => void): void
  clients: { claim(): Promise<void>; get(id: string): Promise<{ url: string; frameType: string } | undefined> }
}

export function registerMeetingPlayback(openReader: () => Read) {
  const worker = globalThis as unknown as Worker
  const route = chrome.runtime.getURL("meeting-recording")
  worker.addEventListener("activate", event => event.waitUntil(worker.clients.claim()))
  worker.addEventListener("fetch", event => {
    if (event.request.url.split("?")[0] !== route) return
    event.respondWith((async () => {
      const client = event.clientId && await worker.clients.get(event.clientId)
      if (!client || client.frameType !== "top-level" ||
        !workspaceSenderAllowed({ id: chrome.runtime.id, url: client.url, frameId: 0 }, chrome.runtime.id)) {
        return new Response(null, { status: 403 })
      }
      return recordingResponse(event.request, openReader())
    })())
  })
}
