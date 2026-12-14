import type { NativeChatProtocol, NativeChatState } from "./native-chat"

type Request = { action: "open"; protocol: NativeChatProtocol } | { action: "test"; chat: NativeChatState }

/** A worker ACK confirms transport only. Wait for the desktop's correlated reply. */
export function requestNativeChat(request: Request, signal: AbortSignal): Promise<string> {
  return new Promise((resolve, reject) => {
    const opening = request.action === "open"
    const id = "native-chat-" + request.action + "-" + crypto.randomUUID()
    const frame = opening
      ? { type: "native.chat.configure", id, user_gesture: true, protocol: request.protocol }
      : { type: "config.test", id, user_gesture: true }
    let timer: ReturnType<typeof setTimeout> | undefined
    const cleanup = () => {
      clearTimeout(timer)
      chrome.runtime.onMessage.removeListener(receive)
      signal.removeEventListener("abort", cancel)
    }
    const fail = (text: string) => { cleanup(); reject(new Error(text)) }
    const cancel = () => fail("已取消等待。")
    const receive = (reply: any, sender: chrome.runtime.MessageSender) => {
      if (sender?.id !== chrome.runtime.id || sender.tab || reply?.id !== id) return
      if (reply.type === "error" && (reply.family === "native.chat" || reply.request_type === frame.type)) {
        fail(typeof reply.error === "string" && reply.error ? reply.error : "桌面端未能完成操作。")
      } else if (opening && reply.type === "native.chat.opened" && reply.protocol === request.protocol) {
        cleanup()
        resolve("已打开「模型连接」，请在桌面端确认设置。")
      } else if (!opening && reply.type === "config.testResult") {
        if (reply.ok !== true || reply.model_name !== request.chat.model_name) {
          fail(typeof reply.error === "string" && reply.error ? reply.error : "无法确认当前模型的测试结果，请重试。")
          return
        }
        cleanup()
        resolve("当前模型连接成功。")
      }
    }
    if (signal.aborted) return cancel()
    if (!opening && (!request.chat.ready || !request.chat.authorized)) return fail("请先在桌面端配置模型并授权。")
    chrome.runtime.onMessage.addListener(receive)
    signal.addEventListener("abort", cancel, { once: true })
    timer = setTimeout(() => fail("桌面端未及时响应，请核对连接后重试。"), opening ? 8_000 : 35_000)
    const unavailable = () => fail("请求未送达，请检查桌面端连接。")
    try {
      chrome.runtime.sendMessage(frame).then(ack => { if (ack?.ok !== true) unavailable() }, unavailable)
    } catch { unavailable() }
  })
}
