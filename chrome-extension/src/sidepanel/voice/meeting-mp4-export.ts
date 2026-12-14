/** Preload only when the user opens a WebM format chooser. */
export function prepareMeetingMp4() {
  return import("mediabunny")
}

const exportScriptNonce = (globalThis.document?.currentScript as HTMLScriptElement | null)?.nonce
let aacEncoder: Promise<void> | undefined

function registerLocalAac(codecs: Awaited<ReturnType<typeof prepareMeetingMp4>>): Promise<void> {
  if (aacEncoder) return aacEncoder
  // The upstream browser build registers with this page's existing Mediabunny instance.
  const host = globalThis as typeof globalThis & {
    Mediabunny?: typeof codecs; MediabunnyAacEncoder?: { registerAacEncoder(): void }
  }
  host.Mediabunny = codecs
  ;(host as Record<symbol, unknown>)[Symbol.for("@mediabunny/aac-encoder:workerUrl")] =
    new URL("/mediabunny-aac-encoder.worker.js", location.href).href
  const script = document.createElement("script")
  script.src = new URL("/mediabunny-aac-encoder.min.js", location.href).href
  if (exportScriptNonce) script.nonce = exportScriptNonce
  aacEncoder = new Promise<void>((resolve, reject) => {
    script.onload = () => {
      try {
        if (!host.MediabunnyAacEncoder) throw new Error("本机 AAC 编码组件未就绪。")
        host.MediabunnyAacEncoder.registerAacEncoder()
        resolve()
      } catch (error) { reject(error) }
    }
    script.onerror = () => reject(new Error("无法读取本机 AAC 编码组件，请重新加载后再试。"))
    document.head.appendChild(script)
  }).catch(error => { aacEncoder = undefined; throw error }).finally(() => script.remove())
  return aacEncoder
}

export interface MeetingExportOptions {
  source: string | Blob | (() => Promise<Blob>)
  filename: string
  bytes: number
  signal: AbortSignal
  onProgress?: (fraction: number) => void
}

const memoryLimit = 128 * 1024 * 1024
const memoryError = "此浏览器最多支持 128 MiB 的内存导出。请用支持选择保存位置的 Chrome 或 Edge 打开。"

async function chooseFile(filename: string, bytes: number): Promise<FileSystemFileHandle | undefined> {
  const picker = (window as Window & {
    showSaveFilePicker?: (options: { suggestedName: string }) => Promise<FileSystemFileHandle>
  }).showSaveFilePicker
  if (picker) return picker.call(window, { suggestedName: filename })
  if (bytes > memoryLimit) throw new Error(memoryError)
}

function downloadBlob(blob: Blob, filename: string) {
  const url = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = url
  link.download = filename
  document.body.append(link)
  try { link.click() }
  finally { link.remove(); setTimeout(() => URL.revokeObjectURL(url), 60_000) }
}

async function localSource(options: MeetingExportOptions): Promise<Blob | URL> {
  const source = typeof options.source === "function" ? await options.source() : options.source
  options.signal.throwIfAborted()
  if (source instanceof Blob) return source
  const url = new URL(source, location.href)
  if (url.origin !== location.origin) throw new Error("只能导出本机会议文件。")
  return url
}

export async function saveMeetingOriginal(options: MeetingExportOptions): Promise<void> {
  const { signal, filename } = options
  signal.throwIfAborted()
  const handle = await chooseFile(filename, options.bytes)
  const source = await localSource(options)
  const expectedBytes = source instanceof Blob && (source as Blob & { partial?: boolean }).partial ? source.size : options.bytes
  const response = source instanceof Blob ? new Response(source) : await fetch(source, { signal, credentials: "same-origin", redirect: "error" })
  if (!response.ok || !response.body) throw new Error("无法读取会议原文件。")
  const reader = response.body.getReader()
  let file: FileSystemWritableFileStream | undefined
  const cancel = () => { void reader.cancel().catch(() => {}) }
  const parts: BlobPart[] = []
  let written = 0
  signal.addEventListener("abort", cancel, { once: true })
  try {
    file = await handle?.createWritable()
    for (;;) {
      signal.throwIfAborted()
      const { value, done } = await reader.read()
      if (done) break
      written += value.byteLength
      if (written > expectedBytes) throw new Error("原文件大小已改变，请重新打开会议。")
      if (file) await file.write(value)
      else {
        if (written > memoryLimit) throw new Error(memoryError)
        parts.push(value)
      }
      options.onProgress?.(written / expectedBytes)
    }
    signal.throwIfAborted()
    if (!written || written !== expectedBytes) throw new Error("原文件没有完整读出。")
    if (file) await file.close()
    else downloadBlob(new Blob(parts), filename)
  } catch (error) {
    await file?.abort().catch(() => {})
    throw error
  } finally {
    signal.removeEventListener("abort", cancel)
    await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
}

export async function exportMeetingMp4(options: MeetingExportOptions): Promise<void> {
  if (/\.mp4$/i.test(options.filename)) return saveMeetingOriginal(options)
  if (!/\.webm$/i.test(options.filename)) throw new Error("只能从会议视频导出 MP4。")
  const { signal } = options
  signal.throwIfAborted()
  const filename = options.filename.replace(/\.webm$/i, ".mp4")
  const handle = await chooseFile(filename, options.bytes)
  const source = await localSource(options)
  const codecs = await prepareMeetingMp4()
  const { BlobSource, Conversion, Input, Mp4OutputFormat, Output, StreamTarget, UrlSource, WEBM } = codecs
  signal.throwIfAborted()
  // MV3 and Mini both load the same packaged worker for WebM alpha planes.
  // Mediabunny otherwise constructs a blob worker, which those pages disallow.
  ;(globalThis as Record<symbol, unknown>)[Symbol.for("mediabunny:workerUrl")] = new URL("/meeting-export-worker.js", location.href).href
  const input = new Input({ formats: [WEBM], source: source instanceof Blob ? new BlobSource(source) : new UrlSource(source, {
    requestInit: { credentials: "same-origin", redirect: "error" }, getRetryDelay: () => null, maxCacheSize: 8 * 1024 * 1024,
  }) })
  let conversion: import("mediabunny").Conversion | undefined
  let file: FileSystemWritableFileStream | undefined
  const cancel = () => { void conversion?.cancel().catch(() => {}); input.dispose() }
  signal.addEventListener("abort", cancel, { once: true })
  try {
    signal.throwIfAborted()
    if (!(await input.getVideoTracks()).length) throw new Error("录制文件没有可导出的视频轨。")
    for (const track of await input.getAudioTracks()) {
      const options = { numberOfChannels: await track.getNumberOfChannels(), sampleRate: await track.getSampleRate() }
      if (await track.getCodec() !== "aac" && !(await codecs.canEncodeAudio("aac", options))) {
        await registerLocalAac(codecs)
        break
      }
    }
    signal.throwIfAborted()
    file = await handle?.createWritable()
    const blocks: Uint8Array<ArrayBuffer>[] = []
    const blockSize = 1024 * 1024
    let outputSize = 0
    const target = new StreamTarget(new WritableStream({
      write(chunk) {
        signal.throwIfAborted()
        if (file) return file.write(chunk)
        const end = chunk.position + chunk.data.byteLength
        if (end > memoryLimit) throw new Error(memoryError)
        // MP4 patches its header after writing the media. Keep seekable blocks
        // only up to the announced memory limit on browsers without a file picker.
        while (blocks.length * blockSize < end) blocks.push(new Uint8Array(blockSize))
        for (let pos = chunk.position; pos < end;) {
          const index = pos % blockSize, length = Math.min(end - pos, blockSize - index)
          blocks[Math.floor(pos / blockSize)].set(chunk.data.subarray(pos - chunk.position, pos - chunk.position + length), index)
          pos += length
        }
        outputSize = Math.max(outputSize, end)
      },
    }), { chunked: true })
    const output = new Output({ target, format: new Mp4OutputFormat({ fastStart: false }) })
    conversion = await Conversion.init({ input, output, video: { codec: "avc" }, audio: { codec: "aac" } })
    signal.throwIfAborted()
    if (!conversion.isValid || conversion.discardedTracks.length) {
      throw new Error("此浏览器无法将全部音视频轨导出为 H.264/AAC MP4。可下载原文件，或换用支持相应编码器的浏览器。")
    }
    conversion.onProgress = options.onProgress
    await conversion.execute()
    signal.throwIfAborted()
    if (file) await file.close()
    else if (outputSize) downloadBlob(new Blob(blocks, { type: "video/mp4" }).slice(0, outputSize, "video/mp4"), filename)
    else throw new Error("MP4 文件为空。")
  } catch (error) {
    if (conversion && conversion.state !== "done" && conversion.state !== "canceled") await conversion.cancel().catch(() => {})
    await file?.abort().catch(() => {})
    signal.throwIfAborted()
    throw error
  } finally {
    signal.removeEventListener("abort", cancel)
    input.dispose()
  }
}
