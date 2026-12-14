/** Serialized by chrome.scripting in the extension's isolated world. A URL is
 * never supplied by the desktop. The exact candidate is retained only in the
 * side panel and compared to the live page before a single navigation. */
export type Link = { label: string; href: string }
export type Excerpt = { title: string; text: string; truncated: boolean; links: Link[] }
export type DocumentRequest =
  | { mode: "identify"; url: string }
  | { mode: "read"; url: string; links: boolean }
  | { mode: "open"; url: string; link: Link; expires: number }

export function selectedDocument(req: DocumentRequest): Excerpt | boolean | "credentials" {
  if (self !== top || document.hidden || document.readyState !== "complete" ||
      document.contentType !== "text/html" || !document.body || location.href !== req.url) return false
  const url = new URL(location.href)
  if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return false
  if (req.mode === "identify") return true

  // Reserve time for the first visible links even if layout checks exhaust
  // the text pass. Keep the combined scan budget at 120 ms.
  const textEnd = performance.now() + (req.mode === "read" && req.links ? 80 : 120)
  const clean = (s: string, limit: number) => s.slice(0, limit).replace(/[\ud800-\udfff]/gu, "\ufffd")
    .replace(/[\s\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]+/gu, " ").trim()
  const excluded = "script,noscript,template,style,iframe,object,embed,svg,canvas,form,input,select,option,textarea,[contenteditable],[role=textbox],[role=combobox],[role=searchbox],[data-private],[aria-hidden=true],[hidden],[inert]"
  const visible = (e: Element) => !e.closest(excluded) && e.isConnected &&
    e.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true }) &&
    getComputedStyle(e).getPropertyValue("-webkit-text-security") === "none" && e.getClientRects().length > 0
  // Do not share a credential page, including its surrounding text.
  if (document.querySelector('input[type=password],input[autocomplete*="password" i],input[autocomplete*="one-time-code" i],input[autocomplete*="cc-" i]')) return "credentials"

  const candidates = (): Link[] => {
    if (document.querySelector("base[target]")) return []
    const linkEnd = performance.now() + (req.mode === "open" ? 120 : 40)
    const links: Link[] = []
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT)
    let visits = 0
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      if (++visits > 5000 || performance.now() >= linkEnd || links.length === 12) break
      if (!(n instanceof HTMLAnchorElement) || !n.hasAttribute("href") ||
          n.matches("[download],[ping],[onclick],[aria-disabled=true],[role]") ||
          (n.target && n.target !== "_self") || n.querySelector(excluded) || !visible(n)) continue
      const r = n.getBoundingClientRect()
      if (r.width <= 0 || r.height <= 0) continue
      const hit = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)
      if (!hit || !n.contains(hit)) continue
      const label = clean(n.innerText, 64)
      if (!label || n.innerText.length > 64 || n.href.length > 512) continue
      try {
        const dest = new URL(n.href)
        if (dest.origin !== url.origin || dest.protocol !== url.protocol || dest.href === url.href ||
            dest.username || dest.password || dest.search || dest.hash || dest.href.includes("?") || dest.href.includes("#")) continue
        if (/logout|logoff|signout|delete|remove|destroy|approve|confirm|cancel|post|share|pay|purchase|checkout|auth|password|credential|token|secret|\bkey\b|退出|注销|删除|付[款费]|购买|授权|提交|下载|口令|密码|验证码/i.test(label + " " + decodeURIComponent(dest.pathname))) continue
        links.push({ label, href: dest.href })
      } catch { /* malformed link */ }
    }
    return links.filter(l => links.filter(r => r.label === l.label).length === 1)
  }
  if (req.mode === "open") {
    const match = candidates().find(l => l.label === req.link.label && l.href === req.link.href)
    if (!match || Date.now() >= req.expires || location.href !== req.url || document.hidden) return false
    // Do not synthesize a mouse event or execute page-provided click handlers.
    location.assign(match.href)
    return true
  }

  let text = "", truncated = false, visits = 0
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT)
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    if (++visits > 5000 || performance.now() >= textEnd) { truncated = true; break }
    const e = n.parentElement
    if (!e || !visible(e)) continue
    const raw = (n as Text).data
    const part = clean(raw, 4096)
    if (part) text += (text ? "\n" : "") + part
    if (text.length > 4096 || raw.length > 4096) { truncated = true; break }
  }
  text = text.slice(0, 4096).replace(/[\ud800-\udfff]/gu, "\ufffd")
  return { title: clean(document.title, 256), text, truncated, links: req.links ? candidates() : [] }
}
