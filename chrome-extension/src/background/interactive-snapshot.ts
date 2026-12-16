import { SnapshotRefusal, type SnapshotRow } from "./interactive-snapshot-cache"
import { articleOrigin } from "./native-article"
import { plainMailto } from "./native-mailto"

/** Fixed isolated-world function. All helpers are lexical: its serialized source
 * accepts data only, never model code, CSS or an arbitrary function argument. */
export function interactiveSnapshotInWorld(this: Element | undefined, request: {
  mode: "collect" | "act" | "structure"; origin?: string; action?: "get_element_info" | "click" | "type" | "hover" | "dblclick" | "select_option" | "fill_form" | "drag_and_drop" | "navigate" | "review_article"; value?: string;
  articlePattern?: string; mailtoPattern?: string; expectedSource?: string;
  fields?: Array<{element_id: number; value: string}>; destination?: number; url?: string;
  expected?: { index: number; signature: string }
  isolated?: { key: string; route: string; siblings?: number[]; background?: boolean }
}, expectedDocument?: Document, ...siblings: Element[]): any {
  const start = performance.now()
  let visits = 0, complete = true
  const budget = () => { if (++visits > 5000 || performance.now() - start > 100) { complete = false; return false } return true }
  const attr = (el: Element, name: string) => Element.prototype.getAttribute.call(el, name) || ""
  const normalized = (text: string) => text.replace(/[\s\u0000-\u001f\u007f-\u009f]+/g, " ").trim()
  // Native text aliases are resolved against these bounded labels only.
  // Any clipping (even if normalization makes the result short) must survive
  // in the signed snapshot; never derive completeness from output length.
  let exactLabel = false
  const labelLimit = (text: string) => {
    let out = "", bytes = 0
    for (const cp of normalized(text)) {
      const n = new TextEncoder().encode(cp).length
      if (Array.from(out).length >= 64 || bytes + n > 128) { exactLabel = false; break }
      out += cp; bytes += n
    }
    return out
  }
  const visibleRect = (el: Element): number[] | undefined => {
    const r = Element.prototype.getBoundingClientRect.call(el)
    if (![r.x, r.y, r.width, r.height].every(Number.isFinite) || r.width <= 0 || r.height <= 0) return
    let left = Math.max(0, r.left), top = Math.max(0, r.top), right = Math.min(innerWidth, r.right), bottom = Math.min(innerHeight, r.bottom)
    for (let p: Element | null = el; p; p = p.parentElement) {
      if (!budget()) return
      if (request.mode === "structure" && (p.hasAttribute("hidden") || attr(p, "aria-hidden") === "true" ||
          p.hasAttribute("contenteditable") || ["form", "select", "textarea", "template", "iframe"].includes(p.localName))) return
      const style = getComputedStyle(p)
      if (request.mode === "structure" && style.contentVisibility === "hidden") return
      if (style.display === "none" || style.visibility === "hidden" || style.visibility === "collapse" || style.opacity === "0" || p.hasAttribute("inert")) return
      if (p !== el && /(hidden|clip|scroll|auto)/.test(style.overflowX + style.overflowY)) {
        const pr = Element.prototype.getBoundingClientRect.call(p)
        if (/(hidden|clip|scroll|auto)/.test(style.overflowX)) { left = Math.max(left, pr.left); right = Math.min(right, pr.right) }
        if (/(hidden|clip|scroll|auto)/.test(style.overflowY)) { top = Math.max(top, pr.top); bottom = Math.min(bottom, pr.bottom) }
      }
    }
    if (right <= left || bottom <= top) return
    return [r.x, r.y, r.width, r.height, left, top, right - left, bottom - top]
  }
  const textOf = (el: Element) => {
    let text = "", count = 0
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT)
    for (let node = walker.nextNode(); node && count < 32 && text.length < 256; node = walker.nextNode()) {
      if (!budget()) break
      count++
      if (node.parentElement && !(node.parentElement instanceof HTMLInputElement) && !(node.parentElement instanceof HTMLTextAreaElement) && !(node.parentElement instanceof HTMLSelectElement) && !node.parentElement.isContentEditable && visibleRect(node.parentElement)) text += " " + (node.textContent || "").slice(0, 256 - text.length)
    }
    if (text.length >= 256 || count >= 32) exactLabel = false
    return text
  }
  const nameOf = (el: Element) => {
    const attrLabel = attr(el, "aria-label") || attr(el, "placeholder")
    exactLabel = attrLabel.length <= 256
    let label = attrLabel.slice(0, 256)
    if (!label && !(el instanceof HTMLInputElement) && !(el instanceof HTMLTextAreaElement) && !(el instanceof HTMLSelectElement) && !(el as HTMLElement).isContentEditable && !["textbox", "combobox"].includes(attr(el, "role"))) label = textOf(el)
    if (!normalized(label) && (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement)) {
      const labels = el.labels
      if (labels && labels.length > 4) exactLabel = false
      for (let i = 0; labels && i < Math.min(4, labels.length) && label.length < 256; i++) {
        if (!budget()) break
        if (visibleRect(labels[i])) label += " " + textOf(labels[i])
      }
    }
    if (label.length >= 256) exactLabel = false
    return labelLimit(label)
  }
  const sensitive = (el: Element) => {
    if (!(el instanceof HTMLInputElement) && !(el instanceof HTMLSelectElement) && !(el instanceof HTMLTextAreaElement)) return false
    const autocomplete = attr(el, "autocomplete")
    return /^(hidden|password|file)$/.test(el.type) || autocomplete.length > 256 || /(?:^|\s)(?:one-time-code|current-password|new-password|username|cc-[a-z-]+)(?:\s|$)/i.test(autocomplete)
  }
  // Keep option values within the isolated-world identity check. They are never part of the model snapshot.
  const optionsOf = (element: Element) => {
    if (!(element instanceof HTMLSelectElement) || element.multiple || element.options.length > 64) return null
    const options = []
    for (const option of Array.from(element.options)) {
      if (!budget() || option.label.length > 128 || option.value.length > 256) return null
      options.push([option.label, option.value, option.matches(":disabled"), option.hidden,
        !!option.closest("[hidden]"), option.selected])
    }
    return options
  }
  const roleOf = (el: Element): string | undefined => {
    if (sensitive(el)) return
    const tag = el.localName
    if (tag === "button") return "button"
    if (tag === "a" && attr(el, "href")) return "link"
    if (tag === "summary") return "summary"
    if (tag === "select") return "combobox"
    if (el instanceof HTMLInputElement) {
      if (el.type === "checkbox" || el.type === "radio") return el.type
      if (["text", "search", "email", "url", "tel"].includes(el.type)) return attr(el, "role") === "combobox" ? "combobox" : "textbox"
    }
    if (el instanceof HTMLTextAreaElement) return "textbox"
    const role = attr(el, "role")
    if (["button", "link", "textbox", "combobox", "checkbox", "radio", "menuitem", "tab", "option"].includes(role)) return role
  }
  const hit = (el: Element, rect: number[]) => {
    const at = document.elementFromPoint(rect[4] + rect[6] / 2, rect[5] + rect[7] / 2)
    return !!at && (at === el || Node.prototype.contains.call(el, at))
  }
  const gather = () => {
    const documents = request.articlePattern ? new RegExp(request.articlePattern) : undefined
    const source = documents && window === top && location.href.length <= 192 && documents.test(location.href)
    const page = request.mailtoPattern && window === top && document.visibilityState === "visible" &&
      location.href === request.expectedSource ? new URL(location.href) : undefined
    const mail = request.mailtoPattern && page?.protocol === "https:" && !page.username && !page.password
      ? new RegExp(request.mailtoPattern) : undefined
    const rows: SnapshotRow[] = [], nodes: Element[] = [], rects: number[][] = []
    const walker = document.createTreeWalker(document.documentElement, NodeFilter.SHOW_ELEMENT)
    for (let node = walker.currentNode as Element | null; node; node = walker.nextNode() as Element | null) {
      if (!budget()) break
      const role = roleOf(node)
      if (!role) continue
      const rect = visibleRect(node)
      if (!rect) { if (!complete) break; continue }
      if (rows.length === 64) { complete = false; break }
      const label = nameOf(node)
      if (!complete) break
      const disabled = node.matches(":disabled") || attr(node, "aria-disabled") === "true"
      const readonly = node.hasAttribute("readonly") || attr(node, "aria-readonly") === "true"
      const field = node instanceof HTMLTextAreaElement || (node instanceof HTMLInputElement && ["text", "search", "email", "url", "tel"].includes(node.type))
      const clickable = node instanceof HTMLButtonElement || node.localName === "summary" || field || (node instanceof HTMLInputElement && ["checkbox", "radio"].includes(node.type)) || (node instanceof HTMLAnchorElement && ["http:", "https:"].includes(node.protocol))
      let state = disabled ? "disabled" : readonly ? "readonly" : "ready"
      if (!disabled && !readonly && field) state = (node as HTMLInputElement).value.length === 0 ? "empty" : "filled"
      else if (!disabled && !readonly && node instanceof HTMLInputElement && ["checkbox", "radio"].includes(node.type)) state = node.checked ? "checked" : "unchecked"
      const actionable = !!label && !disabled && !readonly && hit(node, rect) &&
        !(request.isolated?.background && node instanceof HTMLAnchorElement)
      rows.push({ id: rows.length + 1, role, label, exact_label: exactLabel && !!label, state, can_click: actionable && clickable, can_type: actionable && field, ambiguous: false })
      nodes.push(node); rects.push(rect)
    }
    const counts = new Map<string, number>()
    for (const row of rows) if (row.label) counts.set(row.label, (counts.get(row.label) || 0) + 1)
    for (const row of rows) row.ambiguous = !!row.label && (counts.get(row.label) || 0) > 1
    if (complete && mail) {
      for (const [i, row] of rows.entries()) {
        const a = nodes[i]
        if (!(a instanceof HTMLAnchorElement) || a.protocol !== "mailto:" || row.role !== "link" ||
            !row.exact_label || row.ambiguous || row.state !== "ready" || !hit(a, rects[i]) ||
            a.closest("form,[contenteditable],[aria-hidden=true],[hidden]") || a.parentElement?.closest("a[href]") ||
            a.getAttributeNames().some(name => /^(?:on|download$|ping$|attributionsrc$|target$)/i.test(name))) continue
        const raw = attr(a, "href")
        if (raw.length > 192 || !mail.test(raw) || raw !== a.href) continue
        row.mailto_url = raw
        row.can_click = true
      }
    }
    if (complete && source && documents) {
      for (const [i, row] of rows.entries()) {
        const a = nodes[i]
        if (!(a instanceof HTMLAnchorElement) || row.role !== "link" || !row.exact_label ||
            row.ambiguous || !row.can_click || row.state !== "ready" ||
            a.hasAttribute("download") || a.hasAttribute("ping") || a.hasAttribute("onclick") ||
            a.hasAttribute("attributionsrc") || a.closest("form,[contenteditable],[aria-hidden=true],[hidden]")) continue
        const raw = attr(a, "href")
        if (raw.length <= 192 && documents.test(raw) && a.href === raw && a.origin !== location.origin) row.article_url = raw
      }
    }
    const signature = JSON.stringify(rows.map((row, i) => [row, rects[i], optionsOf(nodes[i])]))
    return { rows, nodes, rects, complete, signature, documentType: document.contentType }
  }
  try {
    if (!["text/html", "application/xhtml+xml"].includes(document.contentType)) return { refused: "SNAPSHOT_UNSUPPORTED_DOCUMENT" }
    if (request.mode === "structure") {
      const url = new URL(location.href)
      if (window !== window.top || url.origin !== request.origin || !["http:", "https:"].includes(url.protocol) ||
          url.username || url.password || !document.body) return { refused: "SNAPSHOT_STALE" }
      // A fixed vocabulary, in DOM order. No text, attributes, shadow trees,
      // form values, frames, links or page-supplied names cross this boundary.
      const tags = []
      const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT)
      for (let el = walker.nextNode() as Element | null; el; el = walker.nextNode() as Element | null) {
        if (!budget()) break
        if (!(el instanceof HTMLElement) ||
            !/^(main|article|section|nav|aside|header|footer|h[1-6]|p|ol|ul|li|table|blockquote)$/.test(el.localName)) continue
        const rect = visibleRect(el)
        if (!rect || !hit(el, rect)) continue
        if (tags.length === 64) { complete = false; break }
        tags.push(el.localName)
      }
      return { tags, truncated: !complete, url: url.href }
    }
    let target = this
    const expected = request.expected
    let verified: ReturnType<typeof gather> | undefined
    if (request.isolated) {
      // chrome.scripting cannot marshal a live node. Retain weak identities in
      // the extension's isolated world only. Never resolve an element again
      // by label, selector or ordinal if the original node was replaced.
      type Handle = { expires: number; nodes: WeakMap<Element,number>; doc: Document }
      const host = globalThis as typeof globalThis & { __cmLiveRows?: Map<string, Handle> }
      const handles = host.__cmLiveRows ??= new Map<string, Handle>()
      const { key, route, background } = request.isolated
      if (window !== window.top || location.href !== route || (background && document.hasFocus())) return { refused: "SNAPSHOT_STALE" }
      for (const [id, h] of handles) if (performance.now() >= h.expires || h.doc !== document) handles.delete(id)
      if (request.mode === "collect") {
        if (handles.size >= 32) handles.delete(handles.keys().next().value!)
        const { rows, rects, complete, signature, nodes } = gather()
        if (complete) handles.set(key, { doc: document, expires: performance.now() + 30000,
          nodes: new WeakMap(nodes.map((n,i)=>[n,i] as const)) })
        return { rows, rects, complete, signature }
      }
      const h = handles.get(key)
      handles.delete(key)
      if (!h || !expected) return { refused: "SNAPSHOT_STALE" }
      expectedDocument = h.doc
      verified = gather()
      const others = request.isolated.siblings ?? []
      if ([expected.index, ...others].some(i => h.nodes.get(verified!.nodes[i]) !== i)) return { refused: "SNAPSHOT_STALE" }
      target = verified.nodes[expected.index]
      siblings = others.map(i=>verified!.nodes[i])
    } else if (request.mode === "collect") return gather()
    if (!target || !expected || target.ownerDocument !== document || expectedDocument !== document || !target.isConnected) return { refused: "SNAPSHOT_STALE" }
    const rect = visibleRect(target)
    if (!rect) return { refused: complete ? "SNAPSHOT_STALE" : "SNAPSHOT_INCOMPLETE" }
    if (!hit(target, rect)) return { refused: "ELEMENT_OCCLUDED" }
    const current = verified ?? gather()
    if (!current.complete) return { refused: "SNAPSHOT_INCOMPLETE" }
    if (current.nodes[expected.index] !== target || current.signature !== expected.signature) return { refused: "SNAPSHOT_STALE" }
    const row = current.rows[expected.index]
    if (row.ambiguous) return { refused: "ELEMENT_AMBIGUOUS" }
    if (row.mailto_url) {
      // Never click, follow an event handler or accept free-form mail content.
      if (request.action !== "navigate" || row.mailto_url !== request.url ||
          !(target instanceof HTMLAnchorElement) || target.href !== row.mailto_url) return { refused: "SNAPSHOT_STALE" }
      location.assign(row.mailto_url)
      return { dispatched: "navigate", target_url: row.mailto_url, locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "get_element_info") {
      const select = target instanceof HTMLSelectElement && !target.multiple && row.state === "ready"
      const standard = target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement ||
        target instanceof HTMLButtonElement || target instanceof HTMLAnchorElement || target.localName === "summary"
      if (!row.label || (!select && !(row.can_click && standard))) return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
      return { locator_kind: "snapshot", tag: target.localName, visible: true, width: rect[2], height: rect[3] }
    }
    if (request.action === "review_article") {
      // Only bind the live anchor. Never click it or navigate the source.
      if (!row.article_url || row.article_url !== request.url) return { refused: "SNAPSHOT_STALE" }
      return { reviewed_article: row.article_url, locator_kind: "snapshot" }
    }
    if (request.action === "navigate") {
      if (!row.can_click || row.role !== "link" || !(target instanceof HTMLAnchorElement) ||
          target.hasAttribute("download") || target.hasAttribute("ping") || target.href !== request.url ||
          target.origin !== location.origin || !["http:", "https:"].includes(target.protocol) ||
          target.username || target.password || target.search || target.hash) return { refused: "SNAPSHOT_STALE" }
      const url = target.href
      location.assign(url)
      return { dispatched: "navigate", target_url: url, locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "fill_form") {
      const fields = request.fields, elements = [target, ...siblings]
      if (!fields || fields.length !== elements.length || fields.length > 8 || new Set(elements).size !== elements.length) return { refused: "SNAPSHOT_STALE" }
      const writes = []
      for (const [i, field] of fields.entries()) {
        const node = elements[i], metadata = current.rows[field.element_id - 1]
        if (current.nodes[field.element_id - 1] !== node || !metadata?.can_type || metadata.ambiguous ||
            (!(node instanceof HTMLInputElement) && !(node instanceof HTMLTextAreaElement)) || sensitive(node) ||
            typeof field.value !== "string" || !field.value.trim() || Array.from(field.value).length > 256 ||
            /[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(field.value) ||
            (node.maxLength >= 0 && field.value.length > node.maxLength)) return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
        writes.push({ node, value: field.value, prototype: node instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype })
      }
      // Bind and validate the whole set before a single mutation. Set all
      // values before dispatching input handlers that may replace DOM nodes.
      for (const write of writes) Object.getOwnPropertyDescriptor(write.prototype, "value")!.set!.call(write.node, write.value)
      for (const {node, value} of writes) {
        if (!node.isConnected || node.ownerDocument !== document || sensitive(node) || node.value !== value) return { refused: "SNAPSHOT_STALE" }
        node.dispatchEvent(new Event("input", { bubbles: true }))
        if (!node.isConnected || node.ownerDocument !== document || sensitive(node)) return { refused: "SNAPSHOT_STALE" }
        node.dispatchEvent(new Event("change", { bubbles: true }))
      }
      return { filled: writes.length, locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "drag_and_drop") {
      const dest = request.destination, drop = siblings[0]
      if (dest === undefined || !drop || siblings.length !== 1 || drop === target || current.nodes[dest] !== drop ||
          !current.rows[dest]?.can_click || current.rows[dest].mailto_url || current.rows[dest].ambiguous || current.rows[dest].state !== "ready" ||
          !row.can_click || row.state !== "ready" || attr(target, "draggable") !== "true") return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
      const transfer = new DataTransfer()
      const fire = (el: Element, type: string) => el.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: transfer }))
      if (!fire(target, "dragstart")) return { refused: "SNAPSHOT_FAILED" }
      try {
        for (const event of ["dragenter","dragover","drop"]) {
          const next = gather()
          if (!next.complete || next.signature !== expected.signature || next.nodes[dest] !== drop || next.nodes[expected.index] !== target) return { refused: "SNAPSHOT_STALE" }
          const allowed = fire(drop, event)
          if (event === "dragover" && allowed) return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
        }
      } finally {
        if (target.isConnected && target.ownerDocument === document) fire(target, "dragend")
      }
      return { dispatched: "drag_and_drop", locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "select_option") {
      if (!(target instanceof HTMLSelectElement) || !row.label || row.role !== "combobox" || row.state !== "ready" ||
          !optionsOf(target) || typeof request.value !== "string" || !request.value.trim() ||
          request.value.length > 128 || target.matches(":disabled") || sensitive(target)) {
        return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
      }
      const matches = Array.from(target.options).filter(o => o.label.trim() === request.value)
      if (matches.length !== 1) return { refused: "ELEMENT_AMBIGUOUS" }
      const option = matches[0]
      if (option.matches(":disabled") || option.closest("[hidden]") || option.hidden ||
          getComputedStyle(option).display === "none" || getComputedStyle(option).visibility !== "visible") {
        return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
      }
      const index = option.index
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "selectedIndex")!.set!.call(target, index)
      target.dispatchEvent(new Event("input", { bubbles: true }))
      target.dispatchEvent(new Event("change", { bubbles: true }))
      if (!target.isConnected || target.selectedIndex !== index || target.options[index] !== option ||
          option.label.trim() !== request.value) return { refused: "SNAPSHOT_FAILED" }
      return { selected: true, locator_kind: "snapshot" }
    }
    if (request.action === "hover" || request.action === "dblclick") {
      if (!row.can_click || !(target instanceof HTMLElement)) return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
      const hover = request.action === "hover"
      target.dispatchEvent(new MouseEvent(hover ? "mouseover" : "dblclick", {
        bubbles: true, cancelable: true, view: window, detail: hover ? 0 : 2,
        clientX: rect[0] + rect[2] / 2, clientY: rect[1] + rect[3] / 2,
      }))
      return { dispatched: request.action, locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "click") {
      // A nested button cannot stand in for a URL or a form submission.
      if (!row.can_click || target.parentElement?.closest("a[href]") ||
          (request.isolated?.background && target instanceof HTMLAnchorElement) ||
          (target instanceof HTMLButtonElement && target.form && target.type !== "button")) {
        return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
      }
      if (!request.isolated?.background && (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)) HTMLElement.prototype.focus.call(target)
      if (request.isolated?.background) {
        // An untrusted click can be ignored. Wait briefly for an observable
        // response without disclosing the page's text or attempting a replay.
        const node = target
        const checked = node instanceof HTMLInputElement && node.checked
        return new Promise(resolve => {
          const finish = (changed:boolean) => {
            observer.disconnect()
            clearTimeout(timer)
            resolve({clicked:true, locator_kind:"snapshot", page_changed:changed, effect_verified:false})
          }
          const observer = new MutationObserver(() => finish(true))
          const timer = setTimeout(()=>finish(false), 1200)
          observer.observe(document.documentElement, {childList:true, subtree:true, characterData:true,
            attributes:true,attributeFilter:["aria-expanded","aria-checked","aria-selected","aria-pressed","class","open","hidden","disabled"]})
          HTMLElement.prototype.click.call(node)
          if (node instanceof HTMLInputElement && checked!==node.checked) finish(true)
        })
      }
      HTMLElement.prototype.click.call(target)
      return { clicked: true, locator_kind: "snapshot" }
    }
    if (request.action === "type") {
      if (!row.can_type || typeof request.value !== "string" || new TextEncoder().encode(request.value).length > 16384) return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
      const prototype = target instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
      Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(target, request.value)
      target.dispatchEvent(new Event("input", { bubbles: true })); target.dispatchEvent(new Event("change", { bubbles: true }))
      if (!target.isConnected || sensitive(target) || (target as HTMLInputElement).value !== request.value) return { refused: "SNAPSHOT_STALE" }
      return { typed: true, locator_kind: "snapshot", chars: Array.from(request.value).length }
    }
    return { refused: "SNAPSHOT_UNSUPPORTED_CONTROL" }
  } catch { return { refused: "SNAPSHOT_FAILED" } }
}

const roles = new Set(["button", "link", "textbox", "combobox", "checkbox", "radio", "menuitem", "tab", "option", "summary"])
const states = new Set(["empty", "filled", "unchecked", "checked", "disabled", "readonly", "ready"])
export function snapshotMetadata(raw: any, native = false, mail = false): { rows: SnapshotRow[]; rects: number[][]; complete: boolean; signature: string } {
  if (!raw || typeof raw.complete !== "boolean" || typeof raw.signature !== "string" || raw.signature.length > 65536 || !Array.isArray(raw.rows) || raw.rows.length > 64 || !Array.isArray(raw.rects) || raw.rects.length !== raw.rows.length) throw new SnapshotRefusal("SNAPSHOT_FAILED")
  const rows = raw.rows.map((v: any, i: number) => {
    if (!v || v.id !== i + 1 || !roles.has(v.role) || !states.has(v.state) || typeof v.label !== "string" || Array.from(v.label).length > 64 || new TextEncoder().encode(v.label).length > 128 || [v.can_click, v.can_type, v.ambiguous].some(x => typeof x !== "boolean")) throw new SnapshotRefusal("SNAPSHOT_FAILED")
    const draft = native && mail && raw.complete && plainMailto(v.mailto_url) && v.role === "link" &&
      v.label && v.exact_label === true && !v.ambiguous && v.can_click && !v.can_type && v.state === "ready" && !v.article_url
    return { id: v.id, role: v.role, label: v.label, state: v.state, can_click: v.can_click && (!v.mailto_url || !!draft), can_type: v.can_type, ambiguous: v.ambiguous,
      ...(draft ? { mailto_url: v.mailto_url } : {}),
      ...(native && v.exact_label === true ? { exact_label: true } : {}),
      ...(native && raw.complete && articleOrigin(v.article_url) ? { article_url:v.article_url } : {}) }
  })
  const rects = raw.rects.map((v: any) => { if (!Array.isArray(v) || v.length !== 8 || !v.every((x: any) => typeof x === "number" && Number.isFinite(x))) throw new SnapshotRefusal("SNAPSHOT_FAILED"); return [...v] })
  return { rows, rects, complete: raw.complete, signature: raw.signature }
}
export function snapshotOutput(id: string, ttl: number, rows: SnapshotRow[], complete: boolean) {
  const data = { snapshot_id: id, expires_in_ms: Math.max(0, Math.min(30000, Math.floor(ttl))), complete, rows: [...rows], table: "" }
  const table = () => data.rows.map(row => `[${row.id}] ${row.role} ${JSON.stringify(row.label)} · ${row.state}`).join("\n")
  data.table = table()
  while (new TextEncoder().encode(JSON.stringify({ success: true, data })).length > 24576) {
    if (data.rows.length === 0) throw new SnapshotRefusal("SNAPSHOT_FAILED")
    data.complete = false; data.rows.pop(); data.table = table()
  }
  if (!data.complete) data.rows = data.rows.map(({article_url, mailto_url, ...row}) => mailto_url ? { ...row, can_click: false } : row)
  return { success: true as const, data }
}
