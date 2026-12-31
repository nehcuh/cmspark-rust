import { SnapshotRefusal, type SnapshotRow } from "./interactive-snapshot-cache"
import { articleOrigin } from "./native-article"
import { plainMailto } from "./native-mailto"

/** Fixed isolated-world function. All helpers are lexical: its serialized source
 * accepts data only, never model code, CSS or an arbitrary function argument. */
export function interactiveSnapshotInWorld(this: Element | undefined, request: {
  mode: "collect" | "act" | "structure"; origin?: string;
  action?: "get_element_info" | "click" | "type" | "hover" | "dblclick" | "select_option" | "fill_form" | "drag_and_drop" | "navigate" | "review_article" | "resolve_link" | "activate_link" | "resolve_enter" | "press_enter";
  value?: string;
  articlePattern?: string; mailtoPattern?: string; expectedSource?: string;
  fields?: Array<{element_id: number; value: string}>; destination?: number; url?: string;
  paramNavV2?: boolean;
  expectedTargetSha256?: string; expectedValueSha256?: string; expectedSubmitDigest?: string;
  offset?: number; limit?: number; viewportOnly?: boolean; allowPartial?: boolean;
  expected?: { index: number; signature: string }
  isolated?: { key: string; route: string; siblings?: number[]; background?: boolean; keepHandle?: boolean }
}, expectedDocument?: Document, ...siblings: Element[]): any {
  let passStart = performance.now()
  let visits = 0, budgetExceeded = false, mutated = false
  const resetPassBudget = () => {
    passStart = performance.now()
    visits = 0
    budgetExceeded = false
  }
  const fail = (refused: string) =>
    mutated
      ? { refused, dispatched: true, outcome_unknown: true }
      : { refused, dispatched: false, proven_not_dispatched: true }
  // Synchronous self-contained SHA-256 for zero-TOCTOU isolated-world verification
  // (works deterministically across https://, http://, and unit test environments).
  const sha256HexSync = (input: string): string => {
    const bytes = new TextEncoder().encode(input)
    const K = [
      0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
      0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
      0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
      0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
      0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
      0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
      0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
      0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2,
    ]
    const H = [0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19]
    const bitLen = bytes.length * 8
    const total = Math.ceil((bytes.length + 9) / 64) * 64
    const padded = new Uint8Array(total)
    padded.set(bytes)
    padded[bytes.length] = 0x80
    const view = new DataView(padded.buffer)
    view.setUint32(total - 8, Math.floor(bitLen / 0x100000000), false)
    view.setUint32(total - 4, bitLen >>> 0, false)
    const W = new Uint32Array(64)
    const rotr = (x: number, n: number) => (x >>> n) | (x << (32 - n))
    for (let off = 0; off < total; off += 64) {
      for (let i = 0; i < 16; i++) W[i] = view.getUint32(off + i * 4, false)
      for (let i = 16; i < 64; i++) {
        const s0 = rotr(W[i - 15], 7) ^ rotr(W[i - 15], 18) ^ (W[i - 15] >>> 3)
        const s1 = rotr(W[i - 2], 17) ^ rotr(W[i - 2], 19) ^ (W[i - 2] >>> 10)
        W[i] = (W[i - 16] + s0 + W[i - 7] + s1) >>> 0
      }
      let [a, b, c, d, e, f, g, h] = H
      for (let i = 0; i < 64; i++) {
        const S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)
        const ch = (e & f) ^ (~e & g)
        const temp1 = (h + S1 + ch + K[i] + W[i]) >>> 0
        const S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)
        const maj = (a & b) ^ (a & c) ^ (b & c)
        const temp2 = (S0 + maj) >>> 0
        h = g; g = f; f = e; e = (d + temp1) >>> 0; d = c; c = b; b = a; a = (temp1 + temp2) >>> 0
      }
      H[0]=(H[0]+a)>>>0; H[1]=(H[1]+b)>>>0; H[2]=(H[2]+c)>>>0; H[3]=(H[3]+d)>>>0
      H[4]=(H[4]+e)>>>0; H[5]=(H[5]+f)>>>0; H[6]=(H[6]+g)>>>0; H[7]=(H[7]+h)>>>0
    }
    return H.map(v => v.toString(16).padStart(8, "0")).join("")
  }
  const inspectImplicitSubmit = (input: Element) => {
    const hasAttr = (el: Element, name: string) => Element.prototype.hasAttribute.call(el, name)
    const getAttr = (el: Element, name: string) => Element.prototype.getAttribute.call(el, name)
    const ownProtoGet = <T>(ctor: { prototype?: object } | undefined, prop: string): ((el: any) => T | undefined) => {
      const desc = ctor?.prototype ? Object.getOwnPropertyDescriptor(ctor.prototype, prop) : undefined
      return typeof desc?.get === "function"
        ? (el: any) => desc.get!.call(el) as T
        : (el: any) => el?.[prop] as T | undefined
    }
    const getInputForm = ownProtoGet<HTMLFormElement | null>(
      typeof HTMLInputElement !== "undefined" ? HTMLInputElement : undefined,
      "form",
    )
    const getInputValue = ownProtoGet<string>(
      typeof HTMLInputElement !== "undefined" ? HTMLInputElement : undefined,
      "value",
    )
    const getInputType = ownProtoGet<string>(
      typeof HTMLInputElement !== "undefined" ? HTMLInputElement : undefined,
      "type",
    )
    const getInputName = ownProtoGet<string>(
      typeof HTMLInputElement !== "undefined" ? HTMLInputElement : undefined,
      "name",
    )
    const getButtonForm = ownProtoGet<HTMLFormElement | null>(
      typeof HTMLButtonElement !== "undefined" ? HTMLButtonElement : undefined,
      "form",
    )
    const getButtonType = ownProtoGet<string>(
      typeof HTMLButtonElement !== "undefined" ? HTMLButtonElement : undefined,
      "type",
    )
    const getButtonValue = ownProtoGet<string>(
      typeof HTMLButtonElement !== "undefined" ? HTMLButtonElement : undefined,
      "value",
    )
    const getButtonName = ownProtoGet<string>(
      typeof HTMLButtonElement !== "undefined" ? HTMLButtonElement : undefined,
      "name",
    )
    const getFormElements = ownProtoGet<ArrayLike<Element>>(
      typeof HTMLFormElement !== "undefined" ? HTMLFormElement : undefined,
      "elements",
    )
    const form = getInputForm(input) ?? null
    const sensitiveControl = (el: Element) => {
      if (!(el instanceof HTMLInputElement) && !(el instanceof HTMLSelectElement) && !(el instanceof HTMLTextAreaElement)) return false
      const ac = attr(el, "autocomplete")
      const elType = el instanceof HTMLInputElement ? (getInputType(el) || "text") : el.type
      return /^(password|file)$/.test(elType) || ac.length > 256 || /(?:^|\s)(?:one-time-code|current-password|new-password|cc-[a-z-]+)(?:\s|$)/i.test(ac)
    }
    const blockingInputTypes = new Set([
      "text", "search", "url", "tel", "email", "password",
      "date", "month", "week", "time", "datetime-local", "number",
    ])
    let hasSensitive = sensitive(input)
    let defaultBtn: HTMLButtonElement | HTMLInputElement | null = null
    let blockingInputs = 0
    if (form) {
      const rawElements = getFormElements(form)
      const elementsList = rawElements && typeof rawElements.length === "number"
        ? Array.from(rawElements)
        : Array.from(document.querySelectorAll("input, select, textarea, button")).filter(el =>
            (el instanceof HTMLInputElement ? getInputForm(el) : (el as any).form) === form,
          )
      for (const el of elementsList) {
        if (sensitiveControl(el)) hasSensitive = true
      }
      // HTML Living Standard §4.10.21.2 Implicit submission:
      // 1) Default button is the first submit button in tree order whose form owner is `form`.
      // 2) If no default button exists, implicit submission happens ONLY when the form has
      //    exactly 1 input blocking implicit submission (`text`/`search`/`url`/`tel`/`email`/
      //    `password`/`date`/`month`/`week`/`time`/`datetime-local`/`number`).
      const allCandidates = Array.from(document.querySelectorAll("button, input"))
      for (const cand of allCandidates) {
        if (cand instanceof HTMLInputElement && getInputForm(cand) === form) {
          const inputType = (getInputType(cand) || "text").toLowerCase()
          if (blockingInputTypes.has(inputType)) blockingInputs++
          if (!defaultBtn && (inputType === "submit" || inputType === "image")) {
            defaultBtn = cand
          }
        } else if (!defaultBtn && cand instanceof HTMLButtonElement && getButtonForm(cand) === form && (getButtonType(cand) || "submit").toLowerCase() === "submit") {
          defaultBtn = cand
        }
      }
    }
    const defaultBtnDisabled = defaultBtn
      ? (Boolean(defaultBtn.disabled) || hasAttr(defaultBtn, "disabled") || Boolean(typeof defaultBtn.matches === "function" && defaultBtn.matches(":disabled")))
      : false
    const willSubmit = form !== null && (defaultBtn !== null ? !defaultBtnDisabled : blockingInputs === 1)
    const baseUri = (document as Document & { baseURI?: string }).baseURI || location.href
    // Match Chromium `FormSubmission::ParseAction` + `StripLeadingAndTrailingHTMLSpaces`:
    // strip ONLY ASCII HTML whitespace (`\t`, `\n`, `\f`, `\r`, ` `), never non-ASCII spaces
    // like U+00A0 (NBSP) which Blink preserves and percent-encodes into the target URL.
    const stripHtmlWhitespace = (raw: string): string => raw.replace(/^[\t\n\f\r ]+|[\t\n\f\r ]+$/g, "")
    const resolveActionUrl = (raw: string | null): string => {
      if (raw === null) return location.href
      const stripped = stripHtmlWhitespace(raw)
      if (!stripped) return location.href
      try {
        return new URL(stripped, baseUri).href
      } catch {
        return stripped
      }
    }
    const effectiveAction = defaultBtn && hasAttr(defaultBtn, "formaction")
      ? resolveActionUrl(getAttr(defaultBtn, "formaction"))
      : (form && hasAttr(form, "action") ? resolveActionUrl(getAttr(form, "action")) : location.href)
    const normalizeMethod = (raw: string | null): string => {
      // Chromium `FormSubmission::ParseMethodType` compares untrimmed ASCII lowercase
      // and falls back to `get` for padded/invalid values (e.g. `" post "` -> `"get"`).
      const m = (raw || "").toLowerCase()
      if (m === "post") return "post"
      if (m === "dialog") return "dialog"
      return "get"
    }
    const effectiveMethod = defaultBtn && hasAttr(defaultBtn, "formmethod")
      ? normalizeMethod(getAttr(defaultBtn, "formmethod"))
      : (form && hasAttr(form, "method") ? normalizeMethod(getAttr(form, "method")) : "get")
    // Bind BOTH HTML §4.10.21.3 attribute-presence target AND Chromium Blink's actual
    // runtime target (`form_submission.cc`: falls back to `<base target>` when empty)
    // so both explicit empty-target changes and Blink's executed browsing context are bound.
    const baseTargetEl = typeof document.querySelector === "function" ? document.querySelector("base[target]") : null
    const inheritedBaseTarget = baseTargetEl ? (getAttr(baseTargetEl, "target") ?? "") : ""
    let attrTarget = ""
    if (defaultBtn && hasAttr(defaultBtn, "formtarget")) {
      attrTarget = getAttr(defaultBtn, "formtarget") ?? ""
    } else if (form && hasAttr(form, "target")) {
      attrTarget = getAttr(form, "target") ?? ""
    } else {
      attrTarget = inheritedBaseTarget
    }
    const effectiveTarget = attrTarget || inheritedBaseTarget
    const normalizeEnctype = (raw: string | null): string => {
      // Chromium `FormSubmission::ParseEncodingType` compares untrimmed ASCII lowercase.
      const e = (raw || "").toLowerCase()
      if (e === "multipart/form-data" || e === "text/plain") return e
      return "application/x-www-form-urlencoded"
    }
    const effectiveEnctype = defaultBtn && hasAttr(defaultBtn, "formenctype")
      ? normalizeEnctype(getAttr(defaultBtn, "formenctype"))
      : (form && hasAttr(form, "enctype") ? normalizeEnctype(getAttr(form, "enctype")) : "application/x-www-form-urlencoded")
    const btnRawName = defaultBtn
      ? String((defaultBtn instanceof HTMLInputElement ? getInputName(defaultBtn) : getButtonName(defaultBtn)) ?? "")
      : ""
    const btnRawValue = defaultBtn
      ? String((defaultBtn instanceof HTMLInputElement ? getInputValue(defaultBtn) : getButtonValue(defaultBtn)) ?? "")
      : ""
    const btnRawType = defaultBtn
      ? String((defaultBtn instanceof HTMLInputElement ? getInputType(defaultBtn) : getButtonType(defaultBtn)) ?? "")
      : ""
    const btnTextSha = defaultBtn
      ? sha256HexSync(normalized((defaultBtn instanceof HTMLInputElement ? btnRawValue : defaultBtn.textContent) || ""))
      : ""
    const btnNameSha = defaultBtn ? sha256HexSync(btnRawName) : ""
    const btnValueSha = defaultBtn ? sha256HexSync(btnRawValue) : ""
    const defaultButtonSig = defaultBtn
      ? `${defaultBtn.localName}:${btnRawType}:${btnNameSha}:${btnValueSha}:${btnTextSha}:${defaultBtnDisabled ? "disabled" : "enabled"}`
      : `none:${blockingInputs}`
    const effectiveSubmitDigest = sha256HexSync(
      [effectiveAction, effectiveMethod, attrTarget, effectiveTarget, effectiveEnctype, defaultButtonSig, willSubmit ? "submit" : "nosubmit"].join("|"),
    )
    const currentValueSha256 = sha256HexSync(getInputValue(input) ?? "")
    let crossOriginOrUnsafe = false
    try {
      const parsedAction = new URL(effectiveAction, baseUri)
      if (!["http:", "https:"].includes(parsedAction.protocol) || parsedAction.origin !== location.origin) {
        crossOriginOrUnsafe = true
      }
    } catch {
      crossOriginOrUnsafe = true
    }
    if (effectiveMethod !== "get" && effectiveMethod !== "post") {
      crossOriginOrUnsafe = true
    }
    if (effectiveTarget && !["_self", ""].includes(effectiveTarget.toLowerCase())) {
      crossOriginOrUnsafe = true
    }
    return {
      form,
      defaultBtn,
      defaultBtnDisabled,
      willSubmit,
      effectiveAction,
      effectiveMethod,
      effectiveTarget,
      hasDefaultButton: defaultBtn !== null,
      effectiveSubmitDigest,
      currentValueSha256,
      crossOriginOrUnsafe,
      hasSensitive,
    }
  }
  const budget = () => { if (budgetExceeded || ++visits > 5000 || performance.now() - passStart > 100) { budgetExceeded = true; return false } return true }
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
    const clipViewport = request.viewportOnly !== false || request.mode === "structure"
    let left = clipViewport ? Math.max(0, r.left) : r.left
    let top = clipViewport ? Math.max(0, r.top) : r.top
    let right = clipViewport ? Math.min(innerWidth, r.right) : r.right
    let bottom = clipViewport ? Math.min(innerHeight, r.bottom) : r.bottom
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
  // A background task always opens a fresh tab. Keep node identity inside
  // that document's isolated world so a renamed button cannot be clicked
  // twice. No page text, form values or site-visible attributes are added.
  const isolatedWorld = globalThis as typeof globalThis & { __cmTaskButtons?: WeakSet<Element> }
  const usedButtons = request.isolated?.background
    ? (isolatedWorld.__cmTaskButtons ??= new WeakSet<Element>()) : undefined
  const gather = () => {
    resetPassBudget()
    const documents = request.articlePattern ? new RegExp(request.articlePattern) : undefined
    const source = documents && window === top && location.href.length <= 192 && documents.test(location.href)
    const page = request.mailtoPattern && window === top && document.visibilityState === "visible" &&
      location.href === request.expectedSource ? new URL(location.href) : undefined
    const mail = request.mailtoPattern && page?.protocol === "https:" && !page.username && !page.password
      ? new RegExp(request.mailtoPattern) : undefined
    const sliceOffset = typeof request.offset === "number" && Number.isInteger(request.offset) && request.offset > 0 ? request.offset : 0
    const sliceLimit = typeof request.limit === "number" && Number.isInteger(request.limit) && request.limit >= 1 && request.limit <= 64 ? request.limit : 64
    let seenEligible = 0
    let hasMore = false
    let passComplete = !budgetExceeded
    const rows: SnapshotRow[] = [], nodes: Element[] = [], rects: number[][] = [], options: Array<any> = []
    const walker = document.createTreeWalker(document.documentElement, NodeFilter.SHOW_ELEMENT)
    for (let node = walker.currentNode as Element | null; node; node = walker.nextNode() as Element | null) {
      if (!budget()) { passComplete = false; break }
      const role = roleOf(node)
      if (!role) continue
      const rect = visibleRect(node)
      if (!rect) { if (budgetExceeded) { passComplete = false; break } continue }
      if (seenEligible < sliceOffset) {
        seenEligible++
        continue
      }
      if (rows.length === sliceLimit) {
        hasMore = true
        passComplete = false
        break
      }
      seenEligible++
      const label = nameOf(node)
      if (budgetExceeded) { passComplete = false; break }
      const disabled = node.matches(":disabled") || attr(node, "aria-disabled") === "true"
      const readonly = node.hasAttribute("readonly") || attr(node, "aria-readonly") === "true"
      const field = node instanceof HTMLTextAreaElement || (node instanceof HTMLInputElement && ["text", "search", "email", "url", "tel"].includes(node.type))
      const clickable = node instanceof HTMLButtonElement || node.localName === "summary" || field || (node instanceof HTMLInputElement && ["checkbox", "radio"].includes(node.type)) || (node instanceof HTMLAnchorElement && ["http:", "https:"].includes(node.protocol))
      let state = disabled ? "disabled" : readonly ? "readonly" : "ready"
      if (!disabled && !readonly && field) state = (node as HTMLInputElement).value.length === 0 ? "empty" : "filled"
      else if (!disabled && !readonly && node instanceof HTMLInputElement && ["checkbox", "radio"].includes(node.type)) state = node.checked ? "checked" : "unchecked"
      const actionable = !!label && !disabled && !readonly && hit(node, rect) &&
        !(request.isolated?.background && node instanceof HTMLAnchorElement)
      const opt = optionsOf(node)
      if (budgetExceeded) { passComplete = false; break }
      rows.push({ id: rows.length + 1, role, label, exact_label: exactLabel && !!label, state, can_click: actionable && clickable && !usedButtons?.has(node), can_type: actionable && field, ambiguous: false })
      nodes.push(node); rects.push(rect); options.push(opt)
      // During replay of a partial snapshot (`mode === "act"` + `allowPartial === true`),
      // stop immediately once all delivered rows in the bound slice are re-verified so
      // thousands of trailing inert elements never re-exhaust the visit budget.
      if (request.mode === "act" && request.allowPartial === true && rows.length === sliceLimit) {
        hasMore = true
        passComplete = false
        break
      }
    }
    if (sliceOffset > 0) passComplete = false
    if (budgetExceeded) { passComplete = false; hasMore = true }
    const partial = request.allowPartial === true && !passComplete && rows.length > 0
    const counts = new Map<string, number>()
    for (const row of rows) if (row.label) counts.set(row.label, (counts.get(row.label) || 0) + 1)
    for (const row of rows) row.ambiguous = !!row.label && (counts.get(row.label) || 0) > 1
    if (passComplete && mail) {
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
    if (passComplete && source && documents) {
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
    const signature = JSON.stringify(rows.map((row, i) => [row, rects[i], options[i]]))
    return {
      rows,
      nodes,
      rects,
      complete: passComplete,
      partial,
      offset: sliceOffset,
      total_scanned: seenEligible,
      has_more: hasMore,
      next_offset: hasMore ? sliceOffset + rows.length : undefined,
      signature,
      documentType: document.contentType,
    }
  }
  try {
    if (!["text/html", "application/xhtml+xml"].includes(document.contentType)) return fail("SNAPSHOT_UNSUPPORTED_DOCUMENT")
    if (request.mode === "structure") {
      const url = new URL(location.href)
      if (window !== window.top || url.origin !== request.origin || !["http:", "https:"].includes(url.protocol) ||
          url.username || url.password || !document.body) return fail("SNAPSHOT_STALE")
      // A fixed vocabulary, in DOM order. No text, attributes, shadow trees,
      // form values, frames, links or page-supplied names cross this boundary.
      const tags = []
      let structComplete = true
      const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT)
      for (let el = walker.nextNode() as Element | null; el; el = walker.nextNode() as Element | null) {
        if (!budget()) { structComplete = false; break }
        if (!(el instanceof HTMLElement) ||
            !/^(main|article|section|nav|aside|header|footer|h[1-6]|p|ol|ul|li|table|blockquote)$/.test(el.localName)) continue
        const rect = visibleRect(el)
        if (!rect || !hit(el, rect)) continue
        if (tags.length === 64) { structComplete = false; break }
        tags.push(el.localName)
      }
      return { tags, truncated: !structComplete || budgetExceeded, url: url.href }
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
      if (window !== window.top || location.href !== route || (background && document.hasFocus())) return fail("SNAPSHOT_STALE")
      for (const [id, h] of handles) if (performance.now() >= h.expires || h.doc !== document) handles.delete(id)
      if (request.mode === "collect") {
        if (handles.size >= 32) handles.delete(handles.keys().next().value!)
        const gathered = gather()
        const { rows, rects, complete, partial, offset, total_scanned, has_more, next_offset, signature, nodes } = gathered
        if (complete || partial) handles.set(key, { doc: document, expires: performance.now() + 30000,
          nodes: new WeakMap(nodes.map((n,i)=>[n,i] as const)) })
        return { rows, rects, complete, partial, offset, total_scanned, has_more, next_offset, signature }
      }
      const h = handles.get(key)
      if (!request.isolated.keepHandle) handles.delete(key)
      if (!h || !expected) return fail("SNAPSHOT_STALE")
      expectedDocument = h.doc
      verified = gather()
      const others = request.isolated.siblings ?? []
      if ([expected.index, ...others].some(i => h.nodes.get(verified!.nodes[i]) !== i)) return fail("SNAPSHOT_STALE")
      target = verified.nodes[expected.index]
      siblings = others.map(i=>verified!.nodes[i])
    } else if (request.mode === "collect") return gather()
    if (!target || !expected || target.ownerDocument !== document || expectedDocument !== document || !target.isConnected) return fail("SNAPSHOT_STALE")
    resetPassBudget()
    const rect = visibleRect(target)
    if (!rect) return fail(budgetExceeded ? "SNAPSHOT_INCOMPLETE" : "SNAPSHOT_STALE")
    if (!hit(target, rect)) return fail("ELEMENT_OCCLUDED")
    const current = verified ?? gather()
    if (!current.complete && !current.partial) return fail("SNAPSHOT_INCOMPLETE")
    if (current.nodes[expected.index] !== target || current.signature !== expected.signature) return fail("SNAPSHOT_STALE")
    const row = current.rows[expected.index]
    if (row.ambiguous) return fail("ELEMENT_AMBIGUOUS")
    if (row.mailto_url) {
      // Never click, follow an event handler or accept free-form mail content.
      if (request.action !== "navigate" || row.mailto_url !== request.url ||
          !(target instanceof HTMLAnchorElement) || target.href !== row.mailto_url) return fail("SNAPSHOT_STALE")
      mutated = true
      location.assign(row.mailto_url)
      return { dispatched: "navigate", target_url: row.mailto_url, locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "get_element_info") {
      const select = target instanceof HTMLSelectElement && !target.multiple && row.state === "ready"
      const standard = target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement ||
        target instanceof HTMLButtonElement || target instanceof HTMLAnchorElement || target.localName === "summary"
      if (!row.label || (!select && !(row.can_click && standard))) return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      return { locator_kind: "snapshot", tag: target.localName, visible: true, width: rect[2], height: rect[3] }
    }
    if (request.action === "review_article") {
      // Only bind the live anchor. Never click it or navigate the source.
      if (!row.article_url || row.article_url !== request.url) return fail("SNAPSHOT_STALE")
      return { reviewed_article: row.article_url, locator_kind: "snapshot" }
    }
    if (request.action === "resolve_link") {
      if (!row.can_click || row.role !== "link" || !(target instanceof HTMLAnchorElement) ||
          target.hasAttribute("download") || target.hasAttribute("ping") ||
          !["http:", "https:"].includes(target.protocol) || target.username || target.password) {
        return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      const href = target.href
      return {
        phase: "resolved",
        href,
        target_sha256: sha256HexSync(href),
        origin: target.origin,
        same_origin: target.origin === location.origin,
        has_query: Boolean(target.search || target.hash),
        locator_kind: "snapshot",
        dispatched: false,
        proven_not_dispatched: true,
      }
    }
    if (request.action === "activate_link") {
      if (!row.can_click || row.role !== "link" || !(target instanceof HTMLAnchorElement) ||
          target.hasAttribute("download") || target.hasAttribute("ping") ||
          !["http:", "https:"].includes(target.protocol) || target.username || target.password ||
          typeof request.expectedTargetSha256 !== "string") {
        return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      const href = target.href
      const liveSha = sha256HexSync(href)
      if (liveSha !== request.expectedTargetSha256) {
        return fail("LINK_TARGET_DRIFT")
      }
      mutated = true
      location.assign(href)
      return { dispatched: "activate_link", target_sha256: liveSha, locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "resolve_enter") {
      // Strictly allow single-line native <input> text controls ONLY; NEVER <textarea>.
      if (!row.can_type || !(target instanceof HTMLInputElement) || !["text", "search", "email", "url", "tel"].includes((target.type || "text").toLowerCase())) {
        return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      // Strictly verify active focus; NEVER auto-refocus.
      if (document.activeElement !== target) {
        return fail("FOCUS_DRIFT")
      }
      const info = inspectImplicitSubmit(target)
      return {
        phase: "resolved_enter",
        current_value_sha256: info.currentValueSha256,
        effective_submit_digest: info.effectiveSubmitDigest,
        effective_action: info.effectiveAction,
        effective_method: info.effectiveMethod,
        effective_target: info.effectiveTarget,
        has_default_button: info.hasDefaultButton,
        will_submit: info.willSubmit,
        cross_origin_or_unsafe_override: info.crossOriginOrUnsafe,
        requires_takeover: info.hasSensitive,
        takeover_reason: info.hasSensitive
          ? "SENSITIVE_FORM_CONTROL"
          : (info.crossOriginOrUnsafe ? "CROSS_ORIGIN_OR_UNSAFE_SUBMIT_OVERRIDE" : ""),
        locator_kind: "snapshot",
        dispatched: false,
        proven_not_dispatched: true,
      }
    }
    if (request.action === "press_enter") {
      // Strictly allow single-line native <input> text controls ONLY; NEVER <textarea>.
      if (!row.can_type || !(target instanceof HTMLInputElement) || !["text", "search", "email", "url", "tel"].includes((target.type || "text").toLowerCase()) ||
          typeof request.expectedValueSha256 !== "string" || typeof request.expectedSubmitDigest !== "string") {
        return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      // Strictly verify live active focus BEFORE dispatch; NEVER auto-refocus.
      if (document.activeElement !== target) {
        return fail("FOCUS_DRIFT")
      }
      const info = inspectImplicitSubmit(target)
      if (info.hasSensitive || info.crossOriginOrUnsafe) {
        return fail("HUMAN_TAKEOVER_REQUIRED")
      }
      if (info.currentValueSha256 !== request.expectedValueSha256 ||
          info.effectiveSubmitDigest !== request.expectedSubmitDigest) {
        return fail("SNAPSHOT_STALE")
      }
      mutated = true
      const down = new KeyboardEvent("keydown", { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true, cancelable: true })
      const downAllowed = target.dispatchEvent(down)
      const pressAllowed = downAllowed && target.isConnected && target.ownerDocument === document
        ? target.dispatchEvent(new KeyboardEvent("keypress", { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true, cancelable: true }))
        : false
      if (downAllowed && pressAllowed && info.form && info.willSubmit) {
        // Re-verify live focus, input value, and effective submission target AFTER
        // synchronous key handlers before triggering manual implicit submission (`R3-P1-04`).
        if (!target.isConnected || target.ownerDocument !== document || document.activeElement !== target) {
          return fail("FOCUS_DRIFT")
        }
        const postInfo = inspectImplicitSubmit(target)
        if (postInfo.hasSensitive || postInfo.crossOriginOrUnsafe) {
          return fail("HUMAN_TAKEOVER_REQUIRED")
        }
        if (
          postInfo.form !== info.form ||
          !postInfo.willSubmit ||
          postInfo.currentValueSha256 !== request.expectedValueSha256 ||
          postInfo.effectiveSubmitDigest !== request.expectedSubmitDigest
        ) {
          return fail("SNAPSHOT_STALE")
        }
        if (postInfo.defaultBtn) {
          HTMLElement.prototype.click.call(postInfo.defaultBtn)
        } else if (typeof HTMLFormElement !== "undefined" && typeof HTMLFormElement.prototype?.requestSubmit === "function") {
          HTMLFormElement.prototype.requestSubmit.call(postInfo.form)
        } else if (typeof postInfo.form.requestSubmit === "function") {
          postInfo.form.requestSubmit()
        }
      }
      if (target.isConnected && target.ownerDocument === document) {
        target.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true, cancelable: true }))
      }
      return {
        dispatched: "press_key",
        key_sent: "Enter",
        locator_kind: "snapshot",
        focused_enter: true,
        effective_submit_digest: info.effectiveSubmitDigest,
        effect_verified: false,
      }
    }
    if (request.action === "navigate") {
      const allowQuery = request.paramNavV2 === true
      if (!row.can_click || row.role !== "link" || !(target instanceof HTMLAnchorElement) ||
          target.hasAttribute("download") || target.hasAttribute("ping") || target.href !== request.url ||
          target.origin !== location.origin || !["http:", "https:"].includes(target.protocol) ||
          target.username || target.password || (!allowQuery && (target.search || target.hash))) return fail("SNAPSHOT_STALE")
      const url = target.href
      mutated = true
      location.assign(url)
      return { dispatched: "navigate", target_url: url, locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "fill_form") {
      const fields = request.fields, elements = [target, ...siblings]
      if (!fields || fields.length !== elements.length || fields.length > 8 || new Set(elements).size !== elements.length) return fail("SNAPSHOT_STALE")
      const writes = []
      for (const [i, field] of fields.entries()) {
        const node = elements[i], metadata = current.rows[field.element_id - 1]
        if (current.nodes[field.element_id - 1] !== node || !metadata?.can_type || metadata.ambiguous ||
            (!(node instanceof HTMLInputElement) && !(node instanceof HTMLTextAreaElement)) || sensitive(node) ||
            typeof field.value !== "string" || !field.value.trim() || Array.from(field.value).length > 256 ||
            /[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/.test(field.value) ||
            (node.maxLength >= 0 && field.value.length > node.maxLength)) return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
        writes.push({ node, value: field.value, prototype: node instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype })
      }
      // Bind and validate the whole set before a single mutation. Set `mutated = true`
      // BEFORE the first DOM write so any subsequent refusal/throw reports `outcome_unknown: true`.
      mutated = true
      for (const write of writes) Object.getOwnPropertyDescriptor(write.prototype, "value")!.set!.call(write.node, write.value)
      for (const {node, value} of writes) {
        if (!node.isConnected || node.ownerDocument !== document || sensitive(node) || node.value !== value) return fail("SNAPSHOT_STALE")
        node.dispatchEvent(new Event("input", { bubbles: true }))
        if (!node.isConnected || node.ownerDocument !== document || sensitive(node)) return fail("SNAPSHOT_STALE")
        node.dispatchEvent(new Event("change", { bubbles: true }))
      }
      return { dispatched: "fill_form", filled: writes.length, locator_kind: "snapshot", effect_verified: false }
    }
    if (request.action === "drag_and_drop") {
      const dest = request.destination, drop = siblings[0]
      if (dest === undefined || !drop || siblings.length !== 1 || drop === target || current.nodes[dest] !== drop ||
          !current.rows[dest]?.can_click || current.rows[dest].mailto_url || current.rows[dest].ambiguous || current.rows[dest].state !== "ready" ||
          !row.can_click || row.state !== "ready" || attr(target, "draggable") !== "true") return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      const transfer = new DataTransfer()
      const fire = (el: Element, type: string) => el.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: transfer }))
      mutated = true
      if (!fire(target, "dragstart")) return fail("SNAPSHOT_FAILED")
      try {
        for (const event of ["dragenter","dragover","drop"]) {
          const next = gather()
          if ((!next.complete && !next.partial) || next.signature !== expected.signature || next.nodes[dest] !== drop || next.nodes[expected.index] !== target) return fail("SNAPSHOT_STALE")
          const allowed = fire(drop, event)
          if (event === "dragover" && allowed) return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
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
        return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      const matches = Array.from(target.options).filter(o => o.label.trim() === request.value)
      if (matches.length !== 1) return fail("ELEMENT_AMBIGUOUS")
      const option = matches[0]
      if (option.matches(":disabled") || option.closest("[hidden]") || option.hidden ||
          getComputedStyle(option).display === "none" || getComputedStyle(option).visibility !== "visible") {
        return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      const index = option.index
      mutated = true
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "selectedIndex")!.set!.call(target, index)
      target.dispatchEvent(new Event("input", { bubbles: true }))
      target.dispatchEvent(new Event("change", { bubbles: true }))
      if (!target.isConnected || target.selectedIndex !== index || target.options[index] !== option ||
          option.label.trim() !== request.value) return fail("SNAPSHOT_FAILED")
      return { dispatched: "select_option", selected: true, locator_kind: "snapshot" }
    }
    if (request.action === "hover" || request.action === "dblclick") {
      if (!row.can_click || !(target instanceof HTMLElement)) return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      const hover = request.action === "hover"
      mutated = true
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
        return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      mutated = true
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
            resolve({ dispatched: "click", clicked: true, locator_kind: "snapshot", page_changed: changed, effect_verified: false })
          }
          const observer = new MutationObserver(() => finish(true))
          const timer = setTimeout(()=>finish(false), 1200)
          observer.observe(document.documentElement, {childList:true, subtree:true, characterData:true,
            attributes:true,attributeFilter:["aria-expanded","aria-checked","aria-selected","aria-pressed","class","open","hidden","disabled"]})
          if (node instanceof HTMLButtonElement) usedButtons?.add(node)
          HTMLElement.prototype.click.call(node)
          if (node instanceof HTMLInputElement && checked!==node.checked) finish(true)
        })
      }
      HTMLElement.prototype.click.call(target)
      return { dispatched: "click", clicked: true, locator_kind: "snapshot" }
    }
    if (request.action === "type") {
      if (!row.can_type || typeof request.value !== "string" || new TextEncoder().encode(request.value).length > 16384) return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
      const prototype = target instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
      mutated = true
      if (!request.isolated?.background && (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)) {
        HTMLElement.prototype.focus.call(target)
      }
      Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(target, request.value)
      target.dispatchEvent(new Event("input", { bubbles: true })); target.dispatchEvent(new Event("change", { bubbles: true }))
      if (!target.isConnected || sensitive(target) || (target as HTMLInputElement).value !== request.value) return fail("SNAPSHOT_STALE")
      return { dispatched: "type", typed: true, locator_kind: "snapshot", chars: Array.from(request.value).length }
    }
    return fail("SNAPSHOT_UNSUPPORTED_CONTROL")
  } catch { return fail("SNAPSHOT_FAILED") }
}

const roles = new Set(["button", "link", "textbox", "combobox", "checkbox", "radio", "menuitem", "tab", "option", "summary"])
const states = new Set(["empty", "filled", "unchecked", "checked", "disabled", "readonly", "ready"])
export function snapshotMetadata(raw: any, native = false, mail = false): {
  rows: SnapshotRow[]; rects: number[][]; complete: boolean; partial: boolean;
  offset?: number; total_scanned?: number; has_more?: boolean; next_offset?: number; signature: string
} {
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
  return {
    rows, rects, complete: raw.complete, partial: raw.partial === true,
    ...(typeof raw.offset === "number" ? { offset: raw.offset } : {}),
    ...(typeof raw.total_scanned === "number" ? { total_scanned: raw.total_scanned } : {}),
    ...(typeof raw.has_more === "boolean" ? { has_more: raw.has_more } : {}),
    ...(typeof raw.next_offset === "number" ? { next_offset: raw.next_offset } : {}),
    signature: raw.signature,
  }
}
export function snapshotOutput(
  id: string,
  ttl: number,
  rows: SnapshotRow[],
  complete: boolean,
  pagination?: { partial?: boolean; offset?: number; total_scanned?: number; has_more?: boolean; next_offset?: number },
  allowPartial = false,
) {
  const canPartial = allowPartial || pagination?.partial === true
  const baseOffset = typeof pagination?.offset === "number" ? pagination.offset : 0
  const data: Record<string, any> = {
    snapshot_id: id,
    expires_in_ms: Math.max(0, Math.min(30000, Math.floor(ttl))),
    complete,
    ...(pagination?.partial ? { partial: true } : {}),
    ...(pagination?.partial && pagination?.offset !== undefined ? { offset: pagination.offset } : {}),
    ...(pagination?.partial && pagination?.total_scanned !== undefined ? { total_scanned: pagination.total_scanned } : {}),
    ...(pagination?.partial && pagination?.has_more !== undefined ? { has_more: pagination.has_more } : {}),
    ...(pagination?.partial && pagination?.next_offset !== undefined ? { next_offset: pagination.next_offset } : {}),
    rows: rows.map(r => ({ ...r })),
    table: "",
  }
  const table = () => data.rows.map((row: SnapshotRow) => `[${row.id}] ${row.role} ${JSON.stringify(row.label)} · ${row.state}`).join("\n")
  data.table = table()
  let trimmed = false
  const syncAfterTrim = () => {
    data.complete = false
    data.rows = data.rows.map(({ article_url, mailto_url, ...row }: SnapshotRow) => (mailto_url ? { ...row, can_click: false } : row))
    const counts = new Map<string, number>()
    for (const row of data.rows as SnapshotRow[]) if (row.label) counts.set(row.label, (counts.get(row.label) || 0) + 1)
    for (const row of data.rows as SnapshotRow[]) row.ambiguous = !!row.label && (counts.get(row.label) || 0) > 1
    if (canPartial && data.rows.length > 0) {
      data.partial = true
      data.offset = baseOffset
      if (typeof pagination?.total_scanned === "number") data.total_scanned = pagination.total_scanned
      data.has_more = true
      data.next_offset = baseOffset + data.rows.length
    } else {
      delete data.partial
      delete data.has_more
      delete data.next_offset
    }
    data.table = table()
  }
  while (new TextEncoder().encode(JSON.stringify({ success: true, data })).length > 24576) {
    if (data.rows.length === 0) throw new SnapshotRefusal("SNAPSHOT_FAILED")
    trimmed = true
    data.rows.pop()
    syncAfterTrim()
  }
  if (!trimmed && !data.complete) {
    data.rows = data.rows.map(({article_url, mailto_url, ...row}: SnapshotRow) => mailto_url ? { ...row, can_click: false } : row)
  }
  return { success: true as const, data: data as { snapshot_id: string; expires_in_ms: number; complete: boolean; partial?: boolean; offset?: number; total_scanned?: number; has_more?: boolean; next_offset?: number; rows: SnapshotRow[]; table: string } }
}
