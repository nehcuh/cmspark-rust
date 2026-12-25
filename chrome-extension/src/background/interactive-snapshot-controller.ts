import { InteractiveSnapshotCache, SnapshotRefusal, type SnapshotOwner, type SnapshotSlot, type SnapshotBinding, type SnapshotRecord, type SnapshotCode, type SnapshotSlice, SnapshotCleanup } from "./interactive-snapshot-cache"
import { interactiveSnapshotInWorld, snapshotMetadata, snapshotOutput } from "./interactive-snapshot"
import { articlePattern } from "./native-article"
import { mailtoPattern, plainMailto } from "./native-mailto"
import {
  consumeApprovalHandleOnce,
  getBrowserDocumentGeneration,
  redactDisplayUrl,
  signExtBinding,
  verifyExtBinding,
} from "./browser-site-target"

type Cdp = (tabId: number, method: string, params?: any) => Promise<any>
const refused = new Set<SnapshotCode>([
  "SNAPSHOT_SCOPE_REQUIRED",
  "SNAPSHOT_STALE",
  "SNAPSHOT_INCOMPLETE",
  "SNAPSHOT_CAPACITY",
  "SNAPSHOT_UNSUPPORTED_DOCUMENT",
  "SNAPSHOT_UNSUPPORTED_CONTROL",
  "ELEMENT_OCCLUDED",
  "SNAPSHOT_FAILED",
  "ELEMENT_AMBIGUOUS",
  "FOCUS_DRIFT",
  "HUMAN_TAKEOVER_REQUIRED",
  "LINK_TARGET_DRIFT",
  "APPROVAL_HANDLE_REPLAY",
])
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i
export class InteractiveSnapshotController {
  readonly cache: InteractiveSnapshotCache
  constructor(private cdp: Cdp, private tab: (tabId: number) => Promise<{ url?: string }>, cleanup?: SnapshotCleanup) {
    this.cache = new InteractiveSnapshotCache(undefined, undefined, cleanup, () => this.cleanupQuarantines())
  }
  private async cleanupQuarantines() {
    for (const claim of this.cache.cleanup.takeQuarantineCleanup()) {
      try {
        // This direct same-extension command proves an existing client; never attach.
        const proof = await this.cdp(claim.tabId, "Page.getFrameTree")
        if (typeof proof?.frameTree?.frame?.id === "string") await this.cdp(claim.tabId, "Runtime.releaseObjectGroup", { objectGroup: claim.group })
      } catch { /* Keep every inherited claim quarantined, even after successful release. */ }
    }
  }
  private async view(tabId: number, guard: () => void) {
    const tab = await this.tab(tabId); guard()
    if (!tab.url || !/^https?:\/\//.test(tab.url)) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_DOCUMENT")
    const { frameTree } = await this.cdp(tabId, "Page.getFrameTree"); guard()
    const f = frameTree?.frame
    if (typeof f?.id !== "string" || !f.id || typeof f.loaderId !== "string" || !f.loaderId || (f.url + (f.urlFragment || "")) !== tab.url) throw new SnapshotRefusal("SNAPSHOT_STALE")
    const { root } = await this.cdp(tabId, "DOM.getDocument", { depth: 0, pierce: false }); guard()
    if (!Number.isSafeInteger(root?.backendNodeId) || root.backendNodeId <= 0) throw new SnapshotRefusal("SNAPSHOT_STALE")
    const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(tab.url)); guard()
    const urlHash = Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, "0")).join("")
    return { frameId: f.id as string, loaderId: f.loaderId as string, documentId: root.backendNodeId as number, urlHash, url: tab.url }
  }
  private async verify(s: SnapshotSlot, binding: SnapshotBinding) {
    this.cache.check(s)
    if (binding.isolated) {
      const { route, document: id } = binding.isolated
      const frames = await chrome.scripting.executeScript({
        target: { tabId: s.tabId, documentIds: [id] }, world: "ISOLATED", func: () => location.href,
      })
      this.cache.check(s)
      if (frames.length !== 1 || frames[0].frameId !== 0 || frames[0].documentId !== id ||
          frames[0].result !== route) throw new SnapshotRefusal("SNAPSHOT_STALE")
      return route
    }
    const current = await this.view(s.tabId, () => this.cache.check(s))
    this.cache.check(s)
    if (current.frameId !== binding.frameId || current.loaderId !== binding.loaderId || current.documentId !== binding.documentId || current.urlHash !== binding.urlHash) throw new SnapshotRefusal("SNAPSHOT_STALE")
    return current.url
  }
  private value(reply: any, postDispatch = false): any {
    if (reply?.exceptionDetails || !reply?.result || !Object.hasOwn(reply.result, "value")) {
      throw new SnapshotRefusal("SNAPSHOT_FAILED", postDispatch)
    }
    const value = reply.result.value
    if (value?.refused) {
      const provenNotDispatched =
        value.proven_not_dispatched === true &&
        value.dispatched === false &&
        value.outcome_unknown !== true
      throw new SnapshotRefusal(
        refused.has(value.refused) ? value.refused : "SNAPSHOT_FAILED",
        value.outcome_unknown === true || (postDispatch && !provenNotDispatched),
      )
    }
    return value
  }
  private trimSignature(signature: string, deliveredRows: SnapshotRecord["row"][]): string {
    try {
      const entries = JSON.parse(signature)
      if (!Array.isArray(entries) || entries.length < deliveredRows.length) return signature
      const sliced = entries.slice(0, deliveredRows.length)
      for (let i = 0; i < deliveredRows.length; i++) {
        const entry = sliced[i]
        if (Array.isArray(entry) && entry[0] && typeof entry[0] === "object") {
          const row = { ...entry[0], ambiguous: deliveredRows[i].ambiguous }
          if (row.mailto_url) row.can_click = false
          delete row.mailto_url
          delete row.article_url
          sliced[i] = [row, entry[1], entry[2]]
        }
      }
      return JSON.stringify(sliced)
    } catch {
      return signature
    }
  }
  private async release(s: SnapshotSlot, group: string) {
    // Direct existing-session command: cleanup must NEVER ensureAttached/take over.
    try { await this.cdp(s.tabId, "Runtime.releaseObjectGroup", { objectGroup: group }); return true }
    catch { this.cache.holdFailedCleanup(s); return false }
  }
  // Same scoped, one-shot slot and sanitization as the debugger transport.
  // A refusal by Chrome, stale node, or uncertain dispatch is terminal.
  async collectIsolated(
    s: SnapshotSlot,
    route: string,
    background: boolean,
    articles: boolean,
    mailtoCurrent?: () => boolean,
    slice?: SnapshotSlice,
    allowPartial = false,
  ) {
    this.cache.check(s)
    s.initializing = false
    const key = crypto.randomUUID()
    const frames = await chrome.scripting.executeScript({
      target: { tabId: s.tabId, frameIds: [0] }, world: "ISOLATED", func: interactiveSnapshotInWorld,
      args: [{
        mode: "collect",
        isolated: { key, route, background },
        ...(slice?.offset !== undefined ? { offset: slice.offset } : {}),
        ...(slice?.limit !== undefined ? { limit: slice.limit } : {}),
        ...(slice?.viewportOnly !== undefined ? { viewportOnly: slice.viewportOnly } : {}),
        ...(allowPartial ? { allowPartial: true } : {}),
        ...(articles ? { articlePattern } : {}),
        ...(mailtoCurrent ? { mailtoPattern, expectedSource: route } : {}),
      }],
    }).catch(() => { throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_DOCUMENT") })
    this.cache.check(s)
    const frame = frames[0]
    if (frames.length !== 1 || frame.frameId !== 0 || !frame.documentId || !frame.result ||
        mailtoCurrent && !mailtoCurrent()) throw new SnapshotRefusal("SNAPSHOT_STALE")
    const meta = snapshotMetadata(this.value({result:{value:frame.result}}), true, !!mailtoCurrent)
    const isPartial = allowPartial && meta.partial
    const output = snapshotOutput(
      s.id,
      this.cache.remaining(s),
      meta.rows,
      meta.complete,
      isPartial || allowPartial
        ? {
            partial: isPartial,
            offset: meta.offset,
            total_scanned: meta.total_scanned,
            has_more: meta.has_more,
            next_offset: meta.next_offset,
          }
        : undefined,
      allowPartial,
    )
    const deliveredCount = output.data.rows.length
    const effectivePartial = allowPartial && output.data.partial === true && !output.data.complete && deliveredCount > 0
    const trimmed = deliveredCount < meta.rows.length
    const effectiveSlice: SnapshotSlice | undefined = (trimmed || effectivePartial)
      ? { ...slice, offset: output.data.offset ?? slice?.offset ?? 0, limit: deliveredCount }
      : slice
    const effectiveSignature = trimmed ? this.trimSignature(meta.signature, output.data.rows) : meta.signature
    // Debugger identifiers are never consulted for isolated slots.
    this.cache.commit(s, {
      isolated: { document: frame.documentId, route, key, background }, signature: effectiveSignature, articles, mailtoCurrent,
      ...(effectiveSlice ? { slice: effectiveSlice } : {}),
      contextId: 0, documentId: 0, frameId: "", loaderId: "", urlHash: "",
    }, output.data.rows.map((row, i) => ({row, rect: meta.rects[i], backendId: 0})), output.data.complete, effectivePartial)
    return output
  }
  async collect(
    owner: SnapshotOwner,
    tabId: number,
    existing?: SnapshotSlot,
    native = false,
    articles = false,
    mailtoCurrent?: () => boolean,
    slice?: SnapshotSlice,
    allowPartial = false,
  ) {
    const s = existing ?? await this.cache.begin(owner, tabId), group = s.claim.group
    this.cache.check(s)
    if (s.owner.scope_id !== owner.scope_id || s.owner.thread_id !== owner.thread_id || s.tabId !== tabId) throw new SnapshotRefusal("SNAPSHOT_STALE")
    let groupStarted = false, released = false
    let binding!: SnapshotBinding, records!: SnapshotRecord[], output!: ReturnType<typeof snapshotOutput>
    let isPartial = false
    try {
      for (const method of ["Page.enable", "Runtime.enable", "DOM.enable"]) { await this.cdp(tabId, method); this.cache.check(s) }
      const { url, ...first } = await this.view(tabId, () => this.cache.check(s)); this.cache.check(s)
      const world = await this.cdp(tabId, "Page.createIsolatedWorld", { frameId: first.frameId, worldName: "cmspark-numbered-controls-v1" }); this.cache.check(s)
      if (!Number.isSafeInteger(world?.executionContextId) || world.executionContextId <= 0) throw new SnapshotRefusal("SNAPSHOT_FAILED")
      s.initializing = false
      binding = { ...first, contextId: world.executionContextId, signature: "", articles: native && articles,
        ...(slice ? { slice } : {}),
        ...(native && mailtoCurrent && url.startsWith("https://") ? { mailtoCurrent } : {}) }
      s.binding = binding
      await this.verify(s, binding); this.cache.check(s)
      if (binding.mailtoCurrent && !binding.mailtoCurrent()) throw new SnapshotRefusal("SNAPSHOT_STALE")
      const mail = binding.mailtoCurrent ? { mailtoPattern, expectedSource: url } : {}
      groupStarted = true
      const collect = await this.cdp(tabId, "Runtime.callFunctionOn", {
        functionDeclaration: interactiveSnapshotInWorld.toString(),
        executionContextId: binding.contextId,
        arguments: [{
          value: {
            mode: "collect",
            ...mail,
            ...(binding.articles ? {articlePattern} : {}),
            ...(slice?.offset !== undefined ? { offset: slice.offset } : {}),
            ...(slice?.limit !== undefined ? { limit: slice.limit } : {}),
            ...(slice?.viewportOnly !== undefined ? { viewportOnly: slice.viewportOnly } : {}),
            ...(allowPartial ? { allowPartial: true } : {}),
          },
        }],
        objectGroup: group,
        returnByValue: false,
        awaitPromise: false,
      })
      this.cache.check(s)
      if (collect?.exceptionDetails || typeof collect?.result?.objectId !== "string") throw new SnapshotRefusal("SNAPSHOT_FAILED")
      const objectId = collect.result.objectId
      const raw = this.value(await this.cdp(tabId, "Runtime.callFunctionOn", {
        objectId,
        functionDeclaration: "function(){return {refused:this.refused,rows:this.rows,rects:this.rects,complete:this.complete,partial:this.partial,offset:this.offset,total_scanned:this.total_scanned,has_more:this.has_more,next_offset:this.next_offset,signature:this.signature}}",
        returnByValue: true,
      }))
      this.cache.check(s)
      const meta = snapshotMetadata(raw, native, !!binding.mailtoCurrent); binding.signature = meta.signature
      isPartial = allowPartial && meta.partial
      const array = await this.cdp(tabId, "Runtime.callFunctionOn", { objectId, functionDeclaration: "function(){return this.nodes}", objectGroup: group, returnByValue: false }); this.cache.check(s)
      if (typeof array?.result?.objectId !== "string") throw new SnapshotRefusal("SNAPSHOT_FAILED")
      const props = await this.cdp(tabId, "Runtime.getProperties", { objectId: array.result.objectId, ownProperties: true, generatePreview: false }); this.cache.check(s)
      if (!Array.isArray(props?.result) || props.result.length > 65) throw new SnapshotRefusal("SNAPSHOT_FAILED")
      records = []
      for (let i = 0; i < meta.rows.length; i++) {
        const property = props.result.find((p: any) => p?.name === String(i))
        if (typeof property?.value?.objectId !== "string") throw new SnapshotRefusal("SNAPSHOT_FAILED")
        const node = await this.cdp(tabId, "DOM.describeNode", { objectId: property.value.objectId, depth: 0, pierce: false }); this.cache.check(s)
        if (!Number.isSafeInteger(node?.node?.backendNodeId) || node.node.backendNodeId <= 0) throw new SnapshotRefusal("SNAPSHOT_FAILED")
        records.push({ row: meta.rows[i], rect: meta.rects[i], backendId: node.node.backendNodeId })
      }
      await this.verify(s, binding); this.cache.check(s)
      output = snapshotOutput(
        s.id,
        this.cache.remaining(s),
        meta.rows,
        meta.complete,
        isPartial || allowPartial
          ? {
              partial: isPartial,
              offset: meta.offset,
              total_scanned: meta.total_scanned,
              has_more: meta.has_more,
              next_offset: meta.next_offset,
            }
          : undefined,
        allowPartial,
      )
      const deliveredCount = output.data.rows.length
      isPartial = allowPartial && output.data.partial === true && !output.data.complete && deliveredCount > 0
      if (deliveredCount < meta.rows.length) {
        records = records.slice(0, deliveredCount).map((rec, i) => ({ ...rec, row: output.data.rows[i] }))
        binding.slice = { ...binding.slice, offset: output.data.offset ?? binding.slice?.offset ?? 0, limit: deliveredCount }
        binding.signature = this.trimSignature(meta.signature, output.data.rows)
      } else if (isPartial) {
        binding.slice = { ...binding.slice, offset: output.data.offset ?? binding.slice?.offset ?? 0, limit: deliveredCount }
      }
    } catch (e) {
      if (groupStarted) released = await this.release(s, group)
      else released = true
      if (released) await this.cache.finish(s)
      throw e instanceof SnapshotRefusal ? e : new SnapshotRefusal("SNAPSHOT_FAILED")
    }
    released = !groupStarted || await this.release(s, group)
    if (!released) throw new SnapshotRefusal("SNAPSHOT_FAILED")
    try { this.cache.commit(s, binding, records, output.data.complete, isPartial) }
    catch (e) { await this.cache.finish(s); throw e }
    return output
  }
  async act(
    owner: SnapshotOwner,
    tabId: number,
    action:
      | "get_element_info"
      | "click"
      | "type"
      | "hover"
      | "dblclick"
      | "select_option"
      | "fill_form"
      | "drag_and_drop"
      | "navigate"
      | "review_article"
      | "resolve_link"
      | "activate_link"
      | "resolve_enter"
      | "press_enter",
    params: Record<string, any>,
    nativeCurrent?: () => boolean,
  ) {
    const validId = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v) && v >= 1 && v <= 64
    const bindingIds: number[] = []
    const extra: Record<string, unknown> = {}
    const isResolve = action === "resolve_link" || action === "resolve_enter"
    if (action === "fill_form" || action === "drag_and_drop" || action === "navigate" || action === "review_article") {
      const keys = action === "fill_form"
        ? ["fields"]
        : action === "drag_and_drop"
          ? ["element_id", "to_element_id"]
          : ["element_id", "target_url", ...(action === "navigate" && params.param_nav_v2 === true ? ["param_nav_v2"] : [])]
      if (Object.keys(params).some(k => !["tabId","snapshot_id","__thread_id",...keys].includes(k))) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
      if (action === "fill_form") {
        if (!Array.isArray(params.fields) || params.fields.length < 1 || params.fields.length > 8) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
        for (const field of params.fields) {
          if (!field || typeof field !== "object" || Object.keys(field).length !== 2 || !validId(field.element_id) ||
              bindingIds.includes(field.element_id) || typeof field.value !== "string" || !field.value.trim() ||
              Array.from(field.value).length > 256) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
          bindingIds.push(field.element_id)
        }
        extra.fields = params.fields
      } else if (action === "drag_and_drop") {
        if (!validId(params.to_element_id) || params.to_element_id === params.element_id) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
        bindingIds.push(params.element_id, params.to_element_id)
        extra.destination = params.to_element_id - 1
      } else {
        if (typeof params.target_url !== "string" || params.target_url.length > 2048) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
        extra.url = params.target_url
        if (action === "navigate" && params.param_nav_v2 === true) extra.paramNavV2 = true
      }
    }
    if (action === "activate_link") {
      if (typeof params.approval_handle !== "string" || typeof params.ext_binding !== "string" || typeof params.target_sha256 !== "string" || !/^[a-f0-9]{64}$/.test(params.target_sha256)) {
        throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      extra.expectedTargetSha256 = params.target_sha256
    }
    if (action === "press_enter") {
      if (
        typeof params.approval_handle !== "string" ||
        typeof params.ext_binding !== "string" ||
        typeof params.current_value_sha256 !== "string" || !/^[a-f0-9]{64}$/.test(params.current_value_sha256) ||
        typeof params.effective_submit_digest !== "string" || !/^[a-f0-9]{64}$/.test(params.effective_submit_digest)
      ) {
        throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      extra.expectedValueSha256 = params.current_value_sha256
      extra.expectedSubmitDigest = params.effective_submit_digest
    }
    const element = bindingIds[0] ?? params.element_id
    if (typeof params.snapshot_id !== "string" || !uuid.test(params.snapshot_id) || !validId(element) || ["selector", "text", "exact"].some(k => Object.hasOwn(params, k))) throw new SnapshotRefusal("SNAPSHOT_STALE")
    if (action === "type" && (typeof params.value !== "string" || new TextEncoder().encode(params.value).length > 16384)) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
    if (["get_element_info","hover","dblclick","select_option"].includes(action)) {
      const allowed = ["tabId","snapshot_id","element_id","__thread_id", ...(action === "select_option" ? ["value"] : [])]
      if (Object.keys(params).some(k => !allowed.includes(k)) ||
          (action === "select_option" && (typeof params.value !== "string" || !params.value.trim() || params.value.length > 128))) {
        throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
    }
    const s = isResolve
      ? this.cache.peek(owner, tabId, params.snapshot_id)
      : this.cache.reserve(owner, tabId, params.snapshot_id)
    const group = s.claim.group
    const isReadOnlyAction = isResolve || action === "get_element_info" || action === "review_article"
    let groupStarted = false
    let executionSent = false
    try {
      const binding = s.binding, record = s.records[element - 1]
      if (!binding || !record) throw new SnapshotRefusal("SNAPSHOT_STALE")
      if (binding.articles) extra.articlePattern = articlePattern
      if (binding.slice?.offset !== undefined) extra.offset = binding.slice.offset
      if (binding.slice?.limit !== undefined) extra.limit = binding.slice.limit
      if (binding.slice?.viewportOnly !== undefined) extra.viewportOnly = binding.slice.viewportOnly
      if (s.partial) extra.allowPartial = true
      const isMail = action === "navigate" && plainMailto(params.target_url)
      if (isMail && (!binding.mailtoCurrent?.() || !nativeCurrent?.() || record.row.mailto_url !== params.target_url)) {
        throw new SnapshotRefusal("SNAPSHOT_STALE")
      }
      if (!isMail && (record.row.mailto_url || bindingIds.some(id => s.records[id - 1]?.row.mailto_url))) {
        throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
      }
      if (action === "review_article" && (!binding.articles || record.row.article_url !== params.target_url)) {
        throw new SnapshotRefusal("SNAPSHOT_STALE")
      }
      // Stage-3 cryptographic `ext_binding` + single-use `approval_handle` checks BEFORE any DOM dispatch.
      if (action === "activate_link") {
        const docGen = getBrowserDocumentGeneration(tabId) ?? 0
        const validBinding = await verifyExtBinding(
          [owner.scope_id, owner.thread_id, tabId, docGen, s.id, element, "activate_link", params.target_sha256],
          params.ext_binding,
        )
        if (!validBinding) throw new SnapshotRefusal("SNAPSHOT_STALE")
        if (!consumeApprovalHandleOnce(params.approval_handle)) throw new SnapshotRefusal("APPROVAL_HANDLE_REPLAY")
      }
      if (action === "press_enter") {
        const docGen = getBrowserDocumentGeneration(tabId) ?? 0
        const validBinding = await verifyExtBinding(
          [owner.scope_id, owner.thread_id, tabId, docGen, s.id, element, "press_enter", params.current_value_sha256, params.effective_submit_digest],
          params.ext_binding,
        )
        if (!validBinding) throw new SnapshotRefusal("SNAPSHOT_STALE")
        if (!consumeApprovalHandleOnce(params.approval_handle)) throw new SnapshotRefusal("APPROVAL_HANDLE_REPLAY")
      }
      await this.verify(s, binding); this.cache.check(s)
      let data
      const options = action === "type" || action === "select_option" ? { value: params.value } : {}
      const expected = { index: element - 1, signature: binding.signature }
      if (binding.isolated) {
        if (!nativeCurrent?.() || binding.mailtoCurrent && !binding.mailtoCurrent()) throw new SnapshotRefusal("SNAPSHOT_STALE")
        const { document, route, key, background } = binding.isolated
        if (!isReadOnlyAction) executionSent = true
        const frames = await chrome.scripting.executeScript({
          target: { tabId, documentIds: [document] }, world: "ISOLATED", func: interactiveSnapshotInWorld,
          args: [{ mode: "act", action, expected, ...extra, ...options,
            ...(binding.mailtoCurrent ? { mailtoPattern, expectedSource: route } : {}),
            isolated: { key, route, background, siblings: bindingIds.slice(1).map(n => n - 1), ...(isResolve ? { keepHandle: true } : {}) } }],
        })
        if (frames.length !== 1 || (frames[0] as { error?: unknown }).error !== undefined || frames[0].frameId !== 0 || frames[0].documentId !== document ||
            !nativeCurrent()) throw new SnapshotRefusal("SNAPSHOT_STALE", executionSent)
        data = this.value({result:{value:frames[0].result}}, executionSent)
      } else {
        groupStarted = true
        const target = await this.cdp(tabId, "DOM.resolveNode", { backendNodeId: record.backendId, executionContextId: binding.contextId, objectGroup: group }); this.cache.check(s)
        const siblings = []
        for (const index of bindingIds.slice(1)) {
          const other = s.records[index - 1]
          if (!other) throw new SnapshotRefusal("SNAPSHOT_STALE")
          const resolved = await this.cdp(tabId, "DOM.resolveNode", { backendNodeId: other.backendId, executionContextId: binding.contextId, objectGroup: group })
          this.cache.check(s)
          if (typeof resolved?.object?.objectId !== "string") throw new SnapshotRefusal("SNAPSHOT_STALE")
          siblings.push({ objectId: resolved.object.objectId })
        }
        const doc = await this.cdp(tabId, "DOM.resolveNode", { backendNodeId: binding.documentId, executionContextId: binding.contextId, objectGroup: group }); this.cache.check(s)
        if (typeof target?.object?.objectId !== "string" || typeof doc?.object?.objectId !== "string") throw new SnapshotRefusal("SNAPSHOT_STALE")
        const source = await this.verify(s, binding); this.cache.check(s)
        if (binding.mailtoCurrent) {
          if (!nativeCurrent?.() || !binding.mailtoCurrent()) throw new SnapshotRefusal("SNAPSHOT_STALE")
          extra.mailtoPattern = mailtoPattern
          extra.expectedSource = source
        }
        if (!isReadOnlyAction) executionSent = true
        const reply = await this.cdp(tabId, "Runtime.callFunctionOn", { objectId: target.object.objectId, functionDeclaration: interactiveSnapshotInWorld.toString(), arguments: [{ value: { mode: "act", action, ...extra, ...options, expected } }, { objectId: doc.object.objectId }, ...siblings], returnByValue: true, awaitPromise: false })
        data = this.value(reply, executionSent)
      }
      if (action === "resolve_link") {
        if (data?.phase !== "resolved" || typeof data.href !== "string" || typeof data.target_sha256 !== "string") {
          throw new SnapshotRefusal("SNAPSHOT_STALE")
        }
        const display_url = redactDisplayUrl(data.href)
        if (!display_url) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
        const docGen = getBrowserDocumentGeneration(tabId) ?? 0
        const ext_binding = await signExtBinding([
          owner.scope_id, owner.thread_id, tabId, docGen, s.id, element, "activate_link", data.target_sha256,
        ])
        await this.verify(s, binding); this.cache.check(s)
        return {
          success: true as const,
          data: {
            phase: "resolved",
            ext_binding,
            target_sha256: data.target_sha256,
            display_url,
            origin: data.origin,
            same_origin: data.same_origin === true,
            has_query: data.has_query === true,
            doc_generation: docGen,
          },
        }
      }
      if (action === "resolve_enter") {
        if (data?.phase !== "resolved_enter" || typeof data.current_value_sha256 !== "string" || typeof data.effective_submit_digest !== "string") {
          throw new SnapshotRefusal("SNAPSHOT_STALE")
        }
        const display_action_url = redactDisplayUrl(String(data.effective_action || "")) ?? "[unsupported-action]"
        const docGen = getBrowserDocumentGeneration(tabId) ?? 0
        const ext_binding = await signExtBinding([
          owner.scope_id, owner.thread_id, tabId, docGen, s.id, element, "press_enter", data.current_value_sha256, data.effective_submit_digest,
        ])
        await this.verify(s, binding); this.cache.check(s)
        return {
          success: true as const,
          data: {
            phase: "resolved_enter",
            ext_binding,
            current_value_sha256: data.current_value_sha256,
            effective_submit_digest: data.effective_submit_digest,
            display_action_url,
            effective_method: String(data.effective_method || "get"),
            effective_target: String(data.effective_target || ""),
            has_default_button: data.has_default_button === true,
            will_submit: data.will_submit === true,
            cross_origin_or_unsafe_override: data.cross_origin_or_unsafe_override === true,
            requires_takeover: data.requires_takeover === true,
            takeover_reason: String(data.takeover_reason || ""),
            doc_generation: docGen,
          },
        }
      }
      if (action === "review_article") {
        if (data?.reviewed_article !== params.target_url || data?.locator_kind !== "snapshot") throw new SnapshotRefusal("SNAPSHOT_STALE")
        await this.verify(s, binding); this.cache.check(s)
        return { success:true as const, data:{reviewed_article:params.target_url,locator_kind:"snapshot"} }
      }
      if (action === "get_element_info") {
        const row = record.row
        const tags = row.role === "button" ? ["button"] : row.role === "link" ? ["a"]
          : row.role === "summary" ? ["summary"]
          : row.role === "textbox" && row.can_type ? ["input","textarea"]
          : row.role === "combobox" && row.can_type ? ["input"]
          : row.role === "checkbox" || row.role === "radio" ? ["input"]
          : row.role === "combobox" && row.state === "ready" && !row.can_click ? ["select"] : []
        if (!tags.includes(data?.tag) || (!row.can_click && data.tag !== "select") || data.visible !== true ||
            data.locator_kind !== "snapshot" || data.width !== record.rect[2] || data.height !== record.rect[3] ||
            ![data.width, data.height].every(n => Number.isFinite(n) && n >= 1 && n <= 16384)) {
          throw new SnapshotRefusal("SNAPSHOT_FAILED")
        }
        await this.verify(s, binding); this.cache.check(s)
        return { success: true as const, data: {
          locator_kind: "snapshot", snapshot_id: s.id, element_id: element, visible: true,
          tag: data.tag, width: data.width, height: data.height,
        } }
      }
      const acknowledged =
        action === "click" ? data?.clicked === true && data?.dispatched === "click" :
        action === "type" ? data?.typed === true && data?.dispatched === "type" :
        action === "fill_form" ? data?.filled === bindingIds.length && data?.effect_verified === false && data?.dispatched === "fill_form" :
        action === "navigate" ? data?.dispatched === action && data.effect_verified === false && data.target_url === params.target_url :
        action === "activate_link" ? data?.dispatched === "activate_link" && data.effect_verified === false && data.target_sha256 === params.target_sha256 :
        action === "press_enter" ? data?.dispatched === "press_key" && data.key_sent === "Enter" && data.focused_enter === true && data.effect_verified === false && data.effective_submit_digest === params.effective_submit_digest :
        action === "select_option" ? data?.selected === true && data?.dispatched === "select_option" :
        data?.dispatched === action && data.effect_verified === false
      if (!acknowledged || data?.locator_kind !== "snapshot") throw new SnapshotRefusal("SNAPSHOT_FAILED", executionSent)
      return { success: true as const, dispatched: true as const, data }
    } catch (e) { throw e instanceof SnapshotRefusal ? e : new SnapshotRefusal("SNAPSHOT_FAILED", executionSent) }
    finally {
      if (isResolve) {
        if (groupStarted) await this.release(s, group)
      } else if (!groupStarted || await this.release(s, group)) {
        await this.cache.finish(s)
      }
    }
  }
}
