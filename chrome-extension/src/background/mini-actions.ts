import { workspaceSenderAllowed } from './workspace-sender'

const ticketPattern = /^[a-f\d]{8}-[a-f\d]{4}-[a-f\d]{4}-[a-f\d]{4}-[a-f\d]{12}$/i

/** Only an opaque, one-use ticket belongs in a window URL. */
export function miniPagePath(destination: unknown, ticket: unknown, meetingId?: unknown, windowPicker?: unknown): string | undefined {
  if (windowPicker !== undefined) {
    if (windowPicker !== true || ticket !== undefined || meetingId !== undefined ||
        typeof destination !== 'string' || !['mini_capture','mini_ask','mini_ocr','mini_translate_image'].includes(destination)) {
      throw new Error('单窗截图入口无效')
    }
    return 'tabs/mini.html?view=' + destination.slice(5) + '&source=window'
  }
  if (destination === 'mini_translate') return 'tabs/mini.html?view=translate'
  if (destination === 'mini_search') return 'tabs/mini.html?view=search'
  if (destination === 'mini_meeting') {
    if (meetingId === undefined) return 'tabs/workspace.html?view=meeting'
    if (typeof meetingId !== 'string' || !/^[a-zA-Z0-9][a-zA-Z0-9_-]{7,63}$/.test(meetingId)) throw new Error('会议编号无效')
    return 'tabs/workspace.html?view=meeting&meeting=' + encodeURIComponent(meetingId)
  }
  if (!['mini_todo', 'mini_capture', 'mini_ask', 'mini_ocr', 'mini_translate_image'].includes(String(destination))) return undefined
  if (typeof ticket !== 'string' || !ticketPattern.test(ticket)) throw new Error('截图编号无效')
  if (destination === 'mini_todo') return 'tabs/workspace.html?view=todos&capture=todo#todos/capture/mini/' + ticket
  return 'tabs/mini.html?view=' + String(destination).slice(5) + '#' + ticket
}

type Reply = (result: any) => void
export function createMiniRelay() {
  const pending = new Map<string, Reply>()
  return {
    attach(port: chrome.runtime.Port, send: (frame: any) => boolean) {
      let used = false
      let retire: (() => void) | undefined
      port.onDisconnect.addListener(() => { retire?.() })
      port.onMessage.addListener(message => {
        if (used) return
        used = true
        this.request(message, port.sender, result => { try { port.postMessage(result) } catch { /* document closed */ } }, send, release => { retire = release })
      })
    },
    request(message: any, sender: chrome.runtime.MessageSender | undefined, reply: Reply, send: (frame: any) => boolean, onPending?: (release: () => void) => void) {
      const path = sender?.url?.split(/[?#]/)[0]
      const importing = ['activity.import','activity.source','activity.preview','activity.preview_ocr'].includes(message?.type)
      const allowed = importing ? workspaceSenderAllowed(sender, chrome.runtime.id) : message?.type === 'mini.request' && (
        path === chrome.runtime.getURL('tabs/mini.html') ||
        (path === chrome.runtime.getURL('tabs/workspace.html') && message.op === 'claim' && message.action === 'todo'))
      const translation = !importing && ['translation_target', 'translation_run'].includes(message?.op)
      if (message?.op === 'translation_cancel' || (translation && !sender?.documentId) || sender?.id !== chrome.runtime.id || (sender.frameId !== undefined && sender.frameId !== 0) || !allowed) {
        reply({ ok: false, error: '请从快速操作窗口发起请求' })
        return false
      }
      const id = 'mini-' + crypto.randomUUID()
      const { document_id: _untrusted, ...fields } = message
      const documentId = translation || ['ocr','ask','target','claim'].includes(message.op) ? sender.documentId : undefined
      const cancelUpstream = documentId && ['translation_run','ocr','ask'].includes(message.op)
      const timeout = message.type === 'activity.source' ? 15_000 : message.type === 'activity.preview' ? 90_000 :
        message.type === 'activity.preview_ocr' ? 45_000 : importing ? 720_000 : ['ask', 'translation_run'].includes(message.op) ? 305_000 : 55_000
      const timer = setTimeout(() => {
        abandon()
        reply({ ok: false, error: 'Companion 响应超时' })
      }, timeout)
      function release() {
        clearTimeout(timer)
        pending.delete(id)
      }
      function abandon() {
        if (!pending.has(id)) return
        release()
        if (message.type === 'activity.preview' && message.app_id === 'native.window.picker' && message.user_gesture === true) {
          send({ type: 'activity.preview.cancel', id: 'mini-' + crypto.randomUUID(), request_id: id })
        }
        if (cancelUpstream) send({ type: 'mini.request', op: 'translation_cancel', id: 'mini-' + crypto.randomUUID(), request_id: id, document_id: documentId })
      }
      function finish(result: any) {
        release()
        reply(result)
      }
      pending.set(id, finish)
      onPending?.(abandon)
      if (!send({ ...fields, ...(documentId ? { document_id: documentId } : {}), id, type: importing ? message.type : 'mini.request' })) finish({ ok: false, error: 'Companion 未连接' })
      return true
    },
    receive(frame: any) {
      // Never forward a screenshot or document through chrome.runtime.sendMessage.
      const finish = pending.get(frame?.id)
      if (finish && (frame.type === 'mini.result' || frame.type === 'activity.result' || frame.type === 'error')) finish(frame)
      return frame.type === 'mini.result' || (typeof frame.id === 'string' && frame.id.startsWith('mini-'))
    },
    disconnect() {
      for (const finish of pending.values()) finish({ ok: false, error: 'Companion 连接已断开' })
    },
  }
}
