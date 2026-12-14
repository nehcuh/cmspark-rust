// Only the service worker can represent the desktop. Other extension pages can
// send runtime messages, even when their URL belongs to this same extension.
export function isDesktopBroadcast(sender?: chrome.runtime.MessageSender) {
  if (!sender?.id || sender.id !== chrome.runtime.id || sender.tab || sender.documentId || sender.frameId != null) return false
  if (!sender.url) return true
  const worker = chrome.runtime.getManifest?.().background
  return !!worker && "service_worker" in worker && sender.url === chrome.runtime.getURL(worker.service_worker)
}
