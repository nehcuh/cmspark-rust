// A Chrome side panel may have no MessageSender.documentId. A private port
// lives for exactly one panel document and cannot be resumed by a new panel.
export const REVIEW_PORT = "cmspark-context-review"
let review: { port: chrome.runtime.Port; token: string } | undefined

function exchange(port: chrome.runtime.Port, message: object): Promise<any> {
  return new Promise(resolve => {
    const timer = setTimeout(lost, 10000)
    function lost() { finish(undefined) }
    function finish(reply: any) {
      clearTimeout(timer)
      port.onMessage.removeListener(finish)
      port.onDisconnect.removeListener(lost)
      resolve(reply)
    }
    port.onMessage.addListener(finish)
    port.onDisconnect.addListener(lost)
    try { port.postMessage(message) } catch { finish({ok:false}) }
  })
}

export async function matchComposerContext(message: object) {
  review?.port.disconnect()
  review = undefined
  const reply = await chrome.runtime.sendMessage(message)
  // Only an explicit pre-dispatch refusal may switch transport. No retry
  // after a timeout, disconnect or an uncertain submission.
  if (reply?.reason !== "panel") return reply
  const port = chrome.runtime.connect({name: REVIEW_PORT})
  const match = await exchange(port, message)
  if (match?.native && typeof match.token === "string" && match.token) {
    review = { port, token: match.token }
    port.onDisconnect.addListener(() => { if (review?.port === port) review = undefined })
  } else port.disconnect()
  return match
}

export async function sendComposerMessage<T extends {context_review?:{token:string}; siteReview?:string}>(message:T) {
  const token = message.context_review?.token ?? message.siteReview
  if (!review || !token || review.token !== token) return chrome.runtime.sendMessage(message)
  const {port} = review
  review = undefined
  try { return await exchange(port, message) } finally { port.disconnect() }
}
