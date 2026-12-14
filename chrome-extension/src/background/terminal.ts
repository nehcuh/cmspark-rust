// #432 embedded terminal tab lifecycle + Port ⇄ WS relay (spec §3/§4)。
// SW 只转发字节帧，不解析 ANSI；tab 断开 → 主动 terminal.close（杀 PTY 由 companion 执行）。

import {
  isTerminalFrame,
  parseTerminalServerFrame,
  parseTerminalMetrics,
  type TerminalServerFrame,
} from "../terminal/wire"

/** Plasmo builds `src/tabs/embedded-terminal.tsx` → `tabs/embedded-terminal.html`. */
export const EMBEDDED_TERMINAL_PATH = "tabs/embedded-terminal.html"
export const TERMINAL_PORT_NAME = "cmspark-terminal"
const uuid = (v: string) => /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(v)
  && v !== "00000000-0000-0000-0000-000000000000"

export function embeddedTerminalUrl(): string {
  return chrome.runtime.getURL(EMBEDDED_TERMINAL_PATH)
}

/**
 * Tab-to-companion binding. #502 C: a binding is THREAD-bound first (`thread_id` is the key the
 * companion records the embed intent under, and `terminal.open` claims it with the same key).
 * `review_id` is an optional extra scope for the code-review flow, never a requirement.
 *
 * Not exported: the only external contract is `buildTerminalOpenBinding` /
 * `openOrFocusEmbeddedTerminal` (no other module names this type).
 */
type TerminalTabBinding = { thread_id: string; review_id?: string }

/**
 * Derive the tab binding from a `terminal.open_tab` message. A thread-only message MUST keep its
 * thread — requiring `review_id` here silently dropped `thread_id`, so a recorded embed intent
 * could never be claimed and the user landed on a plain login shell. No thread id → unbound tab
 * (the Settings entry point, which asks for no binding).
 */
export function buildTerminalOpenBinding(
  message: { thread_id?: unknown; review_id?: unknown } | null | undefined,
): TerminalTabBinding | undefined {
  const threadId = typeof message?.thread_id === "string" ? message.thread_id : ""
  if (!threadId) return undefined
  const reviewId = typeof message?.review_id === "string" ? message.review_id : ""
  return reviewId ? { thread_id: threadId, review_id: reviewId } : { thread_id: threadId }
}

/** 图谱同款 open-or-focus（knowledge-graph.ts 先例）。 */
export async function openOrFocusEmbeddedTerminal(binding?: TerminalTabBinding, native = false): Promise<void> {
  const requested = new URL(embeddedTerminalUrl())
  if (native) {
    if (!binding?.thread_id) throw new Error("请先选择当前对话。")
    if (binding.review_id !== undefined && !uuid(binding.review_id)) throw new Error("评审编号无效，请从原对话重新打开。")
    requested.searchParams.set("readonly", "1")
  }
  if (binding) {
    requested.searchParams.set("thread_id", binding.thread_id)
    if (binding.review_id) requested.searchParams.set("review_id", binding.review_id)
  }
  const baseUrl = requested.href
  const tabs = await chrome.tabs.query({})
  const existing = tabs.find((t) => {
    if (!t.url) return false
    try {
      const u = new URL(t.url)
      const b = new URL(baseUrl)
      return u.protocol === b.protocol && u.host === b.host && u.pathname === b.pathname
    } catch {
      return false
    }
  })
  if (existing?.id != null) {
    if (binding && new URL(existing.url!).search !== requested.search) {
      throw new Error(
        binding.review_id
          ? "已有其他终端任务，请先关闭原终端后再打开此审阅任务。"
          : "已有其他终端任务，请先关闭原终端后再打开此终端任务。",
      )
    }
    await chrome.tabs.update(existing.id, { active: true })
    if (existing.windowId != null) await chrome.windows.update(existing.windowId, { focused: true })
    return
  }
  await chrome.tabs.create({ url: baseUrl })
}

export type TerminalRelay = {
  handleWsFrame: (msg: unknown) => boolean
  handleConnectionLost: () => void
  detach: () => void
}

/**
 * 建立 tab Port ⇄ companion WS 中继。返回 null 表示发送页面不合法。
 * background/index.ts 持有唯一 relay，并在调用本函数前拒绝第二个 Port。
 */
export function attachTerminalPort(
  port: chrome.runtime.Port,
  wsSend: (frame: Record<string, unknown>) => boolean,
  log: (level: string, event: string, data: Record<string, unknown>) => void,
  transport?: { native: boolean; current(): boolean },
): TerminalRelay | null {
  const native = transport?.native === true
  const channel = native ? crypto.randomUUID() : ""
  const url = port.sender?.url
  const tab = port.sender?.tab
  let thread: string | null = null
  let review: string | null = null
  try {
    const sender = new URL(port.sender?.url || ""), expected = new URL(embeddedTerminalUrl())
    if (port.sender?.id !== chrome.runtime.id || sender.protocol !== expected.protocol || sender.host !== expected.host
      || sender.pathname !== expected.pathname || port.sender?.frameId !== undefined && port.sender.frameId !== 0) throw new Error("sender")
    if (sender.searchParams.has("readonly") !== native) throw new Error("transport")
    if (native) {
      thread = sender.searchParams.get("thread_id")
      review = sender.searchParams.get("review_id")
      if (!thread || sender.searchParams.get("readonly") !== "1" || (review !== null && !uuid(review)) ||
          sender.searchParams.size !== (review ? 3 : 2) ||
          port.sender?.frameId !== 0 || tab?.id == null || tab.windowId == null) throw new Error("tab")
    }
  } catch {
    try { port.postMessage({ type: "terminal.error", code: "sender_forbidden", error: "仅内嵌终端标签页可连接终端通道" }); port.disconnect() } catch {}
    return null
  }
  let sessionId: string | null = null
  let detached = false
  let inputFrames = 0
  let opened = false
  let outputObserved = false
  let ended = false
  const forward = (frame: Record<string, unknown>) =>
    (!transport || transport.current()) && wsSend(native ? { ...frame, channel } : frame) === true
  let checking = false
  const gesture = async (frame: Record<string, unknown>) => {
    if (checking || tab?.id == null) return
    checking = true
    try {
      const [current, win] = await Promise.all([chrome.tabs.get(tab.id), chrome.windows.get(tab.windowId)])
      if (detached || ended) return
      if (!current.active || current.windowId !== tab.windowId || current.url !== url || current.pendingUrl || !win.focused) {
        throw new Error("inactive")
      }
      if (!forward(frame)) relay.handleConnectionLost()
    } catch {
      if (!detached) {
        try { port.postMessage({ type: "terminal.error", id: sessionId, code: "inactive", error: "请在当前窗口的活动终端标签页操作。" }) } catch {}
      }
    } finally { checking = false }
  }

  const relay: TerminalRelay = {
    handleConnectionLost() {
      if (detached || !sessionId) return
      opened = false
      // Companion kills this socket's PTY on close. Reconnecting cannot revive it.
      detached = true
      try {
        port.postMessage({ type: "terminal.error", id: sessionId, code: "disconnected", error: review ? "桌面连接已中断。请回到原对话核对导入状态。" : "连接中断，终端进程已结束。请关闭此页并重新发起编程接力。" })
      } catch { /* tab already gone */ }
    },
    handleWsFrame(msg) {
      if (detached || !isTerminalFrame(msg)) return false
      if (native && (!transport.current() || !sessionId ||
        (msg as { channel?: unknown }).channel !== channel || (msg as {id?: unknown}).id !== sessionId)) return true
      if ((msg as { type: string }).type === "terminal.open_tab") return false
      if (review && !["terminal.opened","terminal.review.received","terminal.error","terminal.closed"].includes((msg as {type:string}).type)) return true
      if ((msg as { type: string }).type === "terminal.heartbeat") {
        // Companion messages wake the worker; a background tab's setInterval may
        // run only once a minute. Reply here while its owned Port remains attached.
        if (opened && (msg as { id?: string }).id === sessionId) {
          const forwarded = forward({ type: "terminal.ping", id: sessionId })
          if (!forwarded && native) relay.handleConnectionLost()
          const metrics = parseTerminalMetrics((msg as { metrics?: unknown }).metrics)
          log("info", "extension.terminal_heartbeat_forwarded", { id: sessionId, forwarded, input_frames: inputFrames, ...(metrics || {}) })
        }
        return true
      }
      const frame = parseTerminalServerFrame(msg)
      if (!frame) return false
      if (review && (
          ended ||
          frame.type === "terminal.opened" && (frame.platform !== "review_only" || frame.review_id !== review) ||
          frame.type === "terminal.review.received" && (!opened || frame.review_id !== review)
      )) return true
      if (sessionId && frame.id && frame.id !== sessionId) return true // 别的会话帧：吞掉不回（单会话）
      if (frame.type === "terminal.opened") opened = true
      if (frame.type === "terminal.closed") { opened = false; ended = true }
      if (frame.type === "terminal.data" && sessionId && frame.id === sessionId && !ended && !outputObserved) {
        outputObserved = true
        // Parser already validated canonical base64 and the unchanged 16KiB cap.
        log("info", "extension.terminal_output_observed", { id: sessionId, seq: frame.seq, bytes: atob(frame.b64).length })
      }
      if (frame.type === "terminal.opened" || frame.type === "terminal.closed" || frame.type === "terminal.error") {
        log("info", "extension.terminal_session_frame", {
          id: sessionId, type: frame.type, input_frames: inputFrames,
          ...("code" in frame ? { code: frame.code } : {}),
        })
      }
      try {
        port.postMessage(frame)
      } catch {
        // tab 已走 — disconnect 监听器会收尾
      }
      return true
    },
    detach() {
      detached = true
    },
  }

  port.onMessage.addListener((raw: unknown) => {
    if (detached) return
    if (!raw || typeof raw !== "object") return
    const m = raw as Record<string, unknown>
    if (native) {
      if (ended) return
      if (review) {
        // A native report tab cannot obtain a PTY or send any terminal control.
        const only = (...keys: string[]) => Object.keys(m).every(k => k === "type" || k === "id" || keys.includes(k))
        if (m.type === "terminal.review.open") {
          if (sessionId || typeof m.id !== "string" || !m.id.startsWith("term.") || !uuid(m.id.slice(5)) ||
              !only("thread_id","review_id","user_gesture") || m.thread_id !== thread || m.review_id !== review ||
              m.user_gesture !== true) return
          sessionId = m.id
          void gesture({ ...m, read_only: true })
          return
        }
        if (!sessionId || sessionId !== m.id) return
        if (m.type === "terminal.review.close" && only()) {
          ended = true
          forward({ type: m.type, id:sessionId })
          return
        }
        if (!opened || m.type !== "terminal.review.submit" || m.user_gesture !== true || !only("user_gesture","report") ||
            !m.report || typeof m.report !== "object" || Array.isArray(m.report)) return
        try { if (new TextEncoder().encode(JSON.stringify(m.report)).byteLength > 64 * 1024) return } catch { return }
        void gesture({ type:m.type, id:sessionId, report:m.report, user_gesture:true })
        return
      }
      if (m.type === "terminal.open") {
        if (sessionId || typeof m.id !== "string" || !m.id || m.thread_id !== thread || m.user_gesture !== true ||
          Object.keys(m).some(key => !["type","id","cols","rows","thread_id","user_gesture"].includes(key))) return
        sessionId = m.id
        void gesture({ ...m, read_only: true })
        return
      }
      if (!sessionId || sessionId !== m.id) return
      if (m.type === "terminal.focus" && opened && m.user_gesture === true) {
        void gesture({ type: "terminal.focus", id: sessionId, user_gesture: true })
        return
      }
      if (m.type === "terminal.close") ended = true
      else if (!opened || typeof m.type !== "string" || !["terminal.resize","terminal.ack","terminal.ping",
          "terminal.pause","terminal.resume","terminal.tail.read"].includes(m.type)) return
      if (!forward(m)) relay.handleConnectionLost()
      return
    }
    if (typeof m.type !== "string" || !["terminal.open", "terminal.input", "terminal.resize", "terminal.ack", "terminal.ping", "terminal.pause", "terminal.resume", "terminal.close", "terminal.review.submit", "terminal.tail.read"].includes(m.type)) return
    if (m.type === "terminal.open") {
      if (sessionId || typeof m.id !== "string" || !m.id) return
      sessionId = m.id
      log("info", "extension.terminal_open_requested", { id: sessionId })
    } else if (!sessionId || m.id !== sessionId) return
    // pi MAJOR-1 ②：WS 未连时 wsSend=false，帧会静默丢失、tab 永挂 connecting——
    // 回推扩展级错误帧让 tab 落 error 态。
    const forwarded = forward(m)
    if (m.type === "terminal.input") inputFrames += 1
    // Diagnose a frozen TUI without logging keyboard bytes, commands or pasted text.
    if (m.type === "terminal.ping" || m.type === "terminal.input" && inputFrames === 1) {
      log("info", "extension.terminal_activity_forwarded", {
        id: sessionId, type: m.type, input_frames: inputFrames, forwarded,
      })
    }
    if (!forwarded) {
      relay.handleConnectionLost()
    }
  })

  port.onDisconnect.addListener(() => {
    if (detached) return
    detached = true
    log("info", "extension.terminal_port_disconnected", { id: sessionId })
    if (sessionId && !ended) forward({ type: review ? "terminal.review.close" : "terminal.close", id: sessionId })
    sessionId = null
  })

  return relay
}
