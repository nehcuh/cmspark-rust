// Browser Bridge — executes tool calls via Chrome APIs and CDP

import { InteractiveSnapshotController } from "./interactive-snapshot-controller"
import { taskWindows } from "./task-windows"
import { SnapshotRefusal, hasSnapshotLocator, snapshotOwner, type SnapshotOwner, type SnapshotSlot } from "./interactive-snapshot-cache"
import { PageSanitizer, pageSanitizer } from "./page-sanitizer"
import { fetchImageAsBase64, promoteFetchSrc, sanitizeImageDim } from "./image-extract-utils"
import { selectorJsLiteral } from "./selector-js-literal"
import {
  browserSiteTarget,
  getBrowserDocumentGeneration,
  verifyLiveBrowserSiteTarget,
} from "./browser-site-target"
import { articleOrigin } from "./native-article"
import { mailtoSource } from "./native-mailto"
import { nativeHorizontalScroll, withToolConnection, type ArticleReview, type ToolConnection } from "./native-browser-guard"
import { readDesktopCaptureGuard } from "../sidepanel/voice/desktop-capture-guard"
import { TaskTabs, taskTabOwner, taskTabHasEdits, type TaskTabOwner } from "./task-tabs"
import { executeEnterpriseBrowser, enterpriseProfileId } from "./enterprise-browser"
import { readPageText, readPageHtml, visiblePageStructure, type PageReadDependencies } from "./page-read-tools"
import type { PageReadChannel } from "./page-read-provenance"
import { pageReadSnapshot, type PageReadRequest, type PageReadSnapshot } from "./page-read-snapshot"
import { TabQueue, coerceTabId } from "./tab-queue"
import { runBrowserDownload } from "./browser-download-handler"
import { runWithDownloadBusyBeforeQueue } from "./download-busy-entry"
import { resolveEvaluateExecution } from "./evaluate-code-policy"
import { buildSpaScrollExpression } from "./spa-scroll-expr"
// Static import (not dynamic): MV3 SW dynamic import("./downloads-find") was
// compiled to a separate chunk that failed importScripts in production
// (thread #dagg58: "downloads-find.xxx.js failed to load"). Goals G1.1.
import { runDownloadsFind } from "./downloads-find"

// Re-export for callers / tests that import from browser-bridge.
export { selectorJsLiteral } from "./selector-js-literal"
export { TabQueue, coerceTabId } from "./tab-queue"
export { buildFindByTextExpression } from "./find-element-by-text"
import {
  buildFindByTextExpression,
  CLICK_HIT_ATTR,
  classifyTextMatchCount,
  type TextMatchResult,
} from "./find-element-by-text"
import {
  codedToolError,
  classifyAttachFailure,
  planLocator,
  classifyInteractiveFailure,
  isInvalidSelectorMessage,
} from "./locator-classify"
import { buildTypeFallbackExpression } from "./type-fallback"
import {
  cdpModifiersFromKeys,
  keysFromLegacyModifierMask,
  windowsVirtualKeyCode,
  selectAllKeyPayloads,
} from "./cdp-keys"
export { runWithDownloadBusyBeforeQueue, isBrowserDownloadToolName } from "./download-busy-entry"
export { resolveEvaluateExecution } from "./evaluate-code-policy"
import { resolveWaitForMode } from "./wait-for-mode"
export { resolveWaitForMode } from "./wait-for-mode"

interface ToolResult {
  success: boolean
  dispatched?: boolean
  outcome_unknown?: boolean
  proven_not_dispatched?: boolean
  data?: any
  error?: string
  error_code?: string
  tab_id?: number
}

// chrome.scripting.InjectionResult in @types/chrome omits the runtime `error` field that Chrome
// sets when an injection fails; include it locally so the fallback-on-injection-error logic in
// scriptingExecute type-checks (audit H7 — the build was shipping with these tsc errors).
type ScriptingResult = chrome.scripting.InjectionResult<any> & { error?: string }

/**
 * Message for a failed selector probe.
 *
 * SECURITY (dual-review pi N1, after I first shipped it wrong): whatever lands
 * in `err.message` is fed to the companion's `classifyError`, which keys on
 * substrings — "security block" resolves to `security`, and the adapter turns
 * that into `shouldStop` / `security_halt`, killing the whole turn. The page can
 * patch `document.querySelector`, so an exception raised by our injected probe
 * is PAGE-CONTROLLED text: embedding it verbatim would let a hostile page end a
 * turn at will. Hence this message only ever contains OUR OWN wording, and the
 * page's text travels separately on the data channel (`page_text_untrusted`),
 * which the classifier never reads.
 */
function probeFailureMessage(channel: "cdp" | "scripting", pageText: string): string {
  if (isInvalidSelectorMessage(pageText)) {
    // Our own literal — deliberately includes the phrase the classifier keys on,
    // so a genuinely broken selector still resolves to INVALID_SELECTOR.
    return `${channel} probe: the page rejected the selector syntax (is not a valid selector)`
  }
  return `${channel} probe: the page raised an exception while evaluating the selector`
}

/** Page text for the data channel only: bounded, and never fed to a classifier. */
function untrustedPageText(...parts: unknown[]): string | undefined {
  const s = parts.map(p => String(p ?? "")).filter(Boolean).join(" | ").slice(0, 300)
  return s || undefined
}

/**
 * A page-side exception, carried WITHOUT page-controlled text in `message`.
 *
 * SECURITY (#554 / #556): any expression we evaluate can be made to throw
 * arbitrary wording by the page. That wording must never reach `err.message`,
 * because the companion's `classifyError` keys on substrings and maps
 * "security block" → `security` → adapter `shouldStop` / `security_halt`, i.e. a
 * hostile page could end a whole turn at will. The page's own text travels on
 * `err.pageText`, which `failInteractive` forwards to the DATA channel
 * (`page_text_untrusted`) where the classifier never looks.
 */
function pageExceptionError(context: string, pageText?: string): Error & { pageText?: string } {
  const err = new Error(context) as Error & { pageText?: string }
  const text = untrustedPageText(pageText)
  if (text) err.pageText = text
  return err
}

export class BrowserBridge {
  private snapshots = new InteractiveSnapshotController((tabId, method, params) => chrome.debugger.sendCommand({ tabId }, method, params), tabId => chrome.tabs.get(tabId))
  private snapshotEventsReady = false
  private attachedTabs: Set<number> = new Set()
  /** Monotonic per-tab and global navigation/document generations so mid-operation navigation invalidates subsequent fallbacks (`R44-P0-01`). */
  private tabNavGen = new Map<number, number>()
  private globalNavGen = 0
  private bumpTabNavGen(tabId: number): void {
    if (typeof tabId !== "number" || !Number.isFinite(tabId)) return
    this.tabNavGen.set(tabId, (this.tabNavGen.get(tabId) ?? 0) + 1)
  }
  /** Implicit image tools resolve active tab after TabQueue; share each tab's attach lifetime. */
  private attachInflight = new Map<number, Promise<void>>()
  private sanitizer: PageSanitizer
  /** ADR-015 defense-in-depth: serialize concurrent ops per tabId (see tab-queue.ts). */
  private tabQueue = new TabQueue()
  /** D13: same-tab browser_download mutual exclusion (reject, do not queue). */
  downloadBusyTabs: Set<number> = new Set()
  // chrome.tabs.onRemoved can fire before tabs.remove resolves. During
  // that call the task's own receipt will invalidate the tab in Rust.
  private removingTaskTabs = new Set<number>()
  removingTaskTab(id: number) { return this.removingTaskTabs.has(id) }
  private taskTabs = new TaskTabs({
    tab: id => chrome.tabs.get(id),
    remove: async id => {
      this.removingTaskTabs.add(id)
      try { await chrome.tabs.remove(id) } finally { this.removingTaskTabs.delete(id) }
    },
    edited: taskTabHasEdits, busy: id => this.downloadBusyTabs.has(id),
    captureGuard: readDesktopCaptureGuard,
  })

  constructor(sanitizer?: PageSanitizer) {
    chrome.tabs.onActivated?.addListener(info => this.taskTabs.adopt(info.tabId))
    chrome.tabs.onRemoved?.addListener(id => this.taskTabs.forget(id))
    // Local identity exists before an administrator registers the first grant.
    void enterpriseProfileId().catch(() => {})
    this.sanitizer = sanitizer || pageSanitizer
    chrome.debugger?.onDetach?.addListener((source) => {
      if (source.tabId) {
        this.attachedTabs.delete(source.tabId)
        this.bumpTabNavGen(source.tabId)
        this.snapshots.cache.invalidateTab(source.tabId)
        console.log(`[BrowserBridge] Tab ${source.tabId} detached externally from debugger.`)
      }
    })
    chrome.tabs?.onUpdated?.addListener((tabId, changeInfo) => {
      if ((typeof changeInfo.url === "string" && changeInfo.url) || changeInfo.status === "loading") {
        this.bumpTabNavGen(tabId)
      }
    })
    chrome.tabs?.onDetached?.addListener((tabId) => {
      this.bumpTabNavGen(tabId)
    })
    chrome.tabs?.onRemoved?.addListener((tabId) => {
      this.bumpTabNavGen(tabId)
    })
    chrome.webNavigation?.onCommitted?.addListener((details) => {
      if (details.frameId === 0) this.bumpTabNavGen(details.tabId)
    })
    chrome.webNavigation?.onHistoryStateUpdated?.addListener((details) => {
      if (details.frameId === 0) this.bumpTabNavGen(details.tabId)
    })
    if (chrome.debugger?.onEvent?.addListener && chrome.tabs.onRemoved?.addListener) {
      this.snapshotEventsReady = true
      chrome.debugger.onEvent.addListener((source, method) => {
        if (typeof source.tabId !== "number") return
        if (method === "Runtime.executionContextsCleared") {
          this.bumpTabNavGen(source.tabId)
          this.snapshots.cache.destroyedContext(source.tabId)
        } else if (["Page.frameNavigated", "Page.navigatedWithinDocument", "DOM.documentUpdated", "Runtime.executionContextDestroyed"].includes(method)) {
          this.bumpTabNavGen(source.tabId)
          this.snapshots.cache.invalidateTab(source.tabId, true)
        }
      })
      chrome.tabs.onRemoved.addListener(tabId => {
        this.bumpTabNavGen(tabId)
        this.snapshots.cache.invalidateTab(tabId)
      })
    }
  }

  clearInteractiveSnapshots() {
    this.globalNavGen += 1
    this.snapshots.cache.clear()
  }
  invalidateInteractiveSnapshots(tabId: number) {
    this.bumpTabNavGen(tabId)
    this.snapshots.cache.invalidateTab(tabId)
  }
  invalidateInteractiveSnapshotThread(threadId: string) { this.snapshots.cache.invalidateThread(threadId) }

  getConfig() {
    return {
      attachedTabCount: this.attachedTabs.size,
    }
  }

  async execute(toolName: string, params: Record<string, any>, locatorScope?: unknown, taskContext?: unknown, connection?: ToolConnection): Promise<ToolResult> {
    const owner = snapshotOwner(locatorScope)
    const tabId = coerceTabId(params?.tabId)
    const taskOwner = taskTabOwner(taskContext)
    this.taskTabs.observe(tabId, taskOwner)
    let observation: SnapshotSlot | undefined
    if (toolName === "get_interactive_snapshot") {
      try {
        if (!owner || params?.__enterprise_guard !== undefined) throw new SnapshotRefusal("SNAPSHOT_SCOPE_REQUIRED")
        if (!Number.isSafeInteger(tabId) || !tabId || tabId <= 0) throw new SnapshotRefusal("SNAPSHOT_STALE")
        observation = await this.snapshots.cache.begin(owner, tabId)
      } catch (e) {
        const code = e instanceof SnapshotRefusal ? e.code : "SNAPSHOT_FAILED"
        return codedToolError(code, "Numbered observation was refused.", { suggested_action: code === "SNAPSHOT_CAPACITY" ? "wait_or_independently_use_legacy_locator_no_automatic_reset" : "refresh_snapshot_or_use_legacy_locator" })
      }
    }
    // D13 / BD-D13: production busy-before-TabQueue lives in runWithDownloadBusyBeforeQueue
    // (unit-tested). Concurrent same-tab browser_download rejects DOWNLOAD_BUSY, not queue.
    try { return await runWithDownloadBusyBeforeQueue({
      toolName,
      params,
      tabId,
      downloadBusyTabs: this.downloadBusyTabs,
      tabQueueRun: (id, fn) => this.tabQueue.run(id, fn),
      executeInner: async (name, p) => {
        const scope = connection && tabId && taskWindows.busy(tabId)
          ? await taskWindows.bind(tabId,name,taskOwner,connection)
          : connection
        if (connection && !scope) return {success:false,error:"TASK_WINDOW_STOPPED"}
        const safe = async () => !scope?.background || !!tabId && await taskWindows.checkPage(tabId,scope.current)
        if (!await safe()) return {success:false,error:"TASK_WINDOW_STOPPED"}
        const result = await withToolConnection(scope, name, p,
          () => this.executeInner(name, p, owner, observation, taskOwner, scope),
          () => this.ensureAttached(p.tabId),
          (url, windowId, review) => this.createTab({url,active:false,wait_for_load:true},
            taskOwner, scope, {windowId,review}))
        return await safe() ? result : {success:false,error:"TASK_WINDOW_STOPPED"}
      },
    }) } finally { if (observation?.state === "capturing") await this.snapshots.cache.finish(observation) }
  }

  /**
   * Atomically verify the bound originating tab + document identity AND insert
   * page-PTT text INSIDE `tabQueue.run(tabId)` so queued tab work can NEVER cause
   * a TOCTOU write into a replacement document (`R35-P0-03`).
   */
  public async insertBoundPageText(opts: {
    tabId: number
    expectedUrl: string
    expectedDocId: string
    gestureId?: string
    text: string
  }): Promise<{ ok: boolean; error?: string; targetChanged?: boolean; outcome_unknown?: boolean }> {
    const stripFrag = (raw: unknown): string => {
      if (typeof raw !== "string") return ""
      const idx = raw.indexOf("#")
      return idx >= 0 ? raw.slice(0, idx) : raw
    }
    const expectedUrl = stripFrag(opts.expectedUrl)
    const expectedDocId = typeof opts.expectedDocId === "string" ? opts.expectedDocId.trim() : ""
    if (!Number.isSafeInteger(opts.tabId) || opts.tabId <= 0 || !expectedDocId || !expectedUrl) {
      return { ok: false, error: "target_unbound", targetChanged: true }
    }
    if (!opts.text) {
      return { ok: false, error: "empty" }
    }
    const queryActiveTab = (): Promise<{ id?: number; url?: string } | undefined> =>
      new Promise((resolve) => {
        try {
          chrome.tabs.query({ active: true, lastFocusedWindow: true }, (tabs) => {
            resolve(tabs?.[0])
          })
        } catch {
          resolve(undefined)
        }
      })
    const sendTabMessage = (payload: Record<string, unknown>): Promise<any> =>
      new Promise((resolve) => {
        if (typeof chrome.tabs?.sendMessage !== "function") {
          resolve(null)
          return
        }
        let settled = false
        const done = (res: any) => {
          if (settled) return
          settled = true
          resolve(chrome.runtime?.lastError ? null : res)
        }
        try {
          const maybePromise = chrome.tabs.sendMessage(
            opts.tabId,
            payload,
            done,
          ) as unknown as Promise<any> | undefined
          if (maybePromise && typeof maybePromise.then === "function") {
            maybePromise.then(done, () => done(null))
          }
        } catch {
          done(null)
        }
      })

    return this.tabQueue.run(opts.tabId, async () => {
      const checkActiveMatches = async (): Promise<{ ok: true } | { ok: false; error: string; targetChanged: true }> => {
        const active = await queryActiveTab()
        if (!active || active.id !== opts.tabId) {
          return { ok: false, error: "target_tab_changed", targetChanged: true }
        }
        if (stripFrag(active.url) !== expectedUrl) {
          return { ok: false, error: "target_document_changed", targetChanged: true }
        }
        return { ok: true }
      }
      const preCheck = await checkActiveMatches()
      if (!preCheck.ok) return preCheck

      // Primary path: atomic in-document verification + DOM insertion in ONE
      // synchronous renderer turn inside the bound content script (`voice-ptt.ts`).
      const commitRes = await sendTabMessage({
        type: "voice.ptt.commit_text",
        docId: expectedDocId,
        expectedUrl,
        ...(opts.gestureId ? { gestureId: opts.gestureId } : {}),
        text: opts.text,
      })
      if (!commitRes || typeof commitRes !== "object" || Array.isArray(commitRes)) {
        // The commit command was already dispatched to the content script; a missing
        // or dropped renderer acknowledgement is a post-dispatch uncertain write (`R40-P1-11`).
        return { ok: false, outcome_unknown: true, error: "insert_outcome_unknown" }
      }
      const resRec = commitRes as Record<string, unknown>
      const COMMIT_SUCCESS_KEYS = new Set(["ok", "sameDoc", "editable", "inserted", "url"])
      const COMMIT_REFUSAL_KEYS = new Set([
        "ok",
        "sameDoc",
        "editable",
        "url",
        "error",
        "targetChanged",
        "unsupported",
        "inserted",
      ])
      // Validate mutually consistent terminal evidence via strict allowlists so
      // contradictory post-dispatch receipts (`{ok:true,inserted:true,outcome_unknown:true}`,
      // `{ok:true,inserted:true,sameDoc:false}`, `{ok:false,unsupported:true,inserted:true}`)
      // ALWAYS fail closed as `insert_outcome_unknown` without composer fallback (`R41-P1-09`).
      if (resRec.ok === true) {
        const keysValid = Object.keys(resRec).every((k) => COMMIT_SUCCESS_KEYS.has(k))
        if (
          keysValid &&
          resRec.inserted === true &&
          resRec.sameDoc === true &&
          resRec.editable === true &&
          typeof resRec.url === "string" &&
          stripFrag(resRec.url) === expectedUrl
        ) {
          this.snapshots.cache.invalidateTab(opts.tabId)
          return { ok: true }
        }
        return { ok: false, outcome_unknown: true, error: "insert_outcome_unknown" }
      }
      if (resRec.ok !== false || ("inserted" in resRec && resRec.inserted !== false)) {
        return { ok: false, outcome_unknown: true, error: "insert_outcome_unknown" }
      }
      if (!Object.keys(resRec).every((k) => COMMIT_REFUSAL_KEYS.has(k))) {
        return { ok: false, outcome_unknown: true, error: "insert_outcome_unknown" }
      }
      for (const bk of ["sameDoc", "editable", "unsupported", "targetChanged"] as const) {
        if (bk in resRec && resRec[bk] !== undefined && typeof resRec[bk] !== "boolean") {
          return { ok: false, outcome_unknown: true, error: "insert_outcome_unknown" }
        }
      }
      for (const sk of ["error", "url"] as const) {
        if (sk in resRec && resRec[sk] !== undefined && typeof resRec[sk] !== "string") {
          return { ok: false, outcome_unknown: true, error: "insert_outcome_unknown" }
        }
      }
      if (
        resRec.targetChanged === true ||
        resRec.sameDoc === false ||
        (typeof resRec.url === "string" && stripFrag(resRec.url) !== expectedUrl)
      ) {
        return { ok: false, error: "target_document_changed", targetChanged: true }
      }
      if (resRec.editable === false) {
        return { ok: false, error: "target_not_editable", targetChanged: true }
      }
      if (resRec.unsupported === true && resRec.sameDoc === true && resRec.editable === true) {
        // Fail closed for unsupported editors: NEVER fall back to tab-scoped CDP
        // `Input.insertText`, which cannot prevent an independent browser navigation
        // between renderer verification and CDP dispatch (`R36-P0-02`).
        return { ok: false, error: "TYPE_UNSUPPORTED_EDITOR" }
      }
      return { ok: false, outcome_unknown: true, error: "insert_outcome_unknown" }
    })
  }

  private async executeInner(toolName: string, params: Record<string, any>, owner?: SnapshotOwner, observation?: SnapshotSlot, taskOwner?: TaskTabOwner, connection?: ToolConnection): Promise<ToolResult> {
    const focusedEnter = toolName === "press_key" && params.key === "Enter" && hasSnapshotLocator(params)
    const numbered = (["get_element_info", "click", "type", "hover", "dblclick", "select_option", "fill_form", "drag_and_drop", "navigate", "activate_link"].includes(toolName) && hasSnapshotLocator(params)) || focusedEnter
    if (toolName === "get_interactive_snapshot" || numbered) {
      try {
        if (!owner || params.__enterprise_guard !== undefined) throw new SnapshotRefusal("SNAPSHOT_SCOPE_REQUIRED")
        if (!Number.isSafeInteger(params.tabId) || params.tabId <= 0) throw new SnapshotRefusal("SNAPSHOT_STALE")
        if (numbered && toolName === "activate_link") {
          if (!connection?.native || !connection.supportsV2?.("activate_link_v2")) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
          const phaseAction = params.phase === "resolve" ? "resolve_link" : params.phase === "execute" ? "activate_link" : undefined
          if (!phaseAction) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
          return await this.snapshots.act(owner, params.tabId, phaseAction, params, connection.current)
        }
        if (focusedEnter) {
          if (!connection?.native || !connection.supportsV2?.("focused_enter_v2")) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
          const phaseAction = params.phase === "resolve_enter" ? "resolve_enter" : params.phase === "execute_enter" ? "press_enter" : undefined
          if (!phaseAction) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_CONTROL")
          return await this.snapshots.act(owner, params.tabId, phaseAction, params, connection.current)
        }
        if (numbered && toolName === "navigate" && connection?.native && params.open_article === true) {
          const {open_article, ...request} = params
          return await this.snapshots.act(owner, params.tabId, "review_article", request, connection.current)
        }
        if (numbered) return await this.snapshots.act(owner, params.tabId, toolName as Parameters<InteractiveSnapshotController["act"]>[2], params, connection?.native ? connection.current : undefined)
        const requested = connection?.native && params.article_links === true
        const mailto = connection?.native && params.mailto_links === true
        const allowPartial = connection?.native === true && !connection.outbound && connection.supportsV2?.("partial_snapshot_v2") === true
        const isolated = connection?.native && !connection.outbound &&
          (connection.background || typeof chrome.scripting?.executeScript === "function")
        if ((!isolated && !this.snapshotEventsReady) || Object.keys(params).some(k => !["tabId", "__thread_id"].includes(k)
            && !(requested && k === "article_links") && !(mailto && k === "mailto_links")
            && !(allowPartial && ["offset", "limit", "viewport_only"].includes(k)))) throw new SnapshotRefusal("SNAPSHOT_FAILED")
        const slice = allowPartial && (params.offset !== undefined || params.limit !== undefined || params.viewport_only !== undefined)
          ? {
              ...(typeof params.offset === "number" ? { offset: params.offset } : {}),
              ...(typeof params.limit === "number" ? { limit: params.limit } : {}),
              ...(typeof params.viewport_only === "boolean" ? { viewportOnly: params.viewport_only } : {}),
            }
          : undefined
        if (!observation) throw new SnapshotRefusal("SNAPSHOT_FAILED")
        this.snapshots.cache.check(observation)
        const target = await chrome.tabs.get(params.tabId)
        this.snapshots.cache.check(observation)
        if (!target.url || !/^https?:\/\//.test(target.url)) throw new SnapshotRefusal("SNAPSHOT_UNSUPPORTED_DOCUMENT")
        const articles = requested && target.active && !target.discarded && !!articleOrigin(target.url)
        if (isolated) {
          if (!connection.current()) throw new SnapshotRefusal("SNAPSHOT_STALE")
          return await this.snapshots.collectIsolated(observation, target.url, connection.background === true,
            !!articles, mailto && mailtoSource(target) ? connection.current : undefined, slice, allowPartial)
        }
        await this.ensureAttached(params.tabId)
        this.snapshots.cache.check(observation)
        return await this.snapshots.collect(owner, params.tabId, observation, connection?.native === true, articles,
          mailto && mailtoSource(target) ? connection.current : undefined, slice, allowPartial)
      } catch (e) {
        if (e instanceof SnapshotRefusal) {
          if (e.outcomeUnknown) {
            return { success: false, dispatched: true, outcome_unknown: true, error: e.code }
          }
          return {
            ...codedToolError(e.code, "Numbered control request was refused.", { suggested_action: e.code === "SNAPSHOT_CAPACITY" ? "wait_or_independently_use_legacy_locator_no_automatic_reset" : "refresh_snapshot_or_use_legacy_locator" }),
            dispatched: false,
            proven_not_dispatched: true,
          }
        }
        const channel = classifyAttachFailure(await this.getTabUrl(params.tabId))
        return {
          ...codedToolError(channel.error_code, "Browser control channel is unavailable.", { suggested_action: "list_tabs" }),
          dispatched: false,
          proven_not_dispatched: true,
        }
      }
    }
    if (typeof params.tabId === "number" && ["navigate", "activate_link", "set_tab_url", "close_tab", "click", "dblclick", "type", "fill_form", "scroll", "scroll_to", "press_key", "hover", "select_option", "drag_and_drop", "evaluate", "upload_file", "browser_download", "download"].includes(toolName)) this.snapshots.cache.invalidateTab(params.tabId)
    if (params.__enterprise_guard !== undefined) return executeEnterpriseBrowser(toolName, params, p => this.screenshot(p))
    try {
      switch (toolName) {
        // Tab tools
        case "list_tabs":
          if (params.__site_context_tab_id !== undefined) {
            const id = params.__site_context_tab_id
            if (!Number.isSafeInteger(id) || id < 0) return { success: false, error: "Invalid context tab id" }
            const requireActive = params.__site_context_require_active === true
            const selected = async () => (await chrome.tabs.query({ active: true, lastFocusedWindow: true }))[0]?.id === id
            if (requireActive && !await selected()) return { success: false, error: "SITE_TARGET_UNAVAILABLE" }
            const tab = await chrome.tabs.get(id)
            const target = await browserSiteTarget(id, tab.url)
            if (requireActive && (!await selected() || (await chrome.tabs.get(id)).url !== tab.url)) return { success: false, error: "SITE_TARGET_UNAVAILABLE" }
            return target ? { success: true, data: { site_target: target } } : { success: false, error: "SITE_TARGET_UNAVAILABLE" }
          }
          return await this.listTabs()
        case "create_tab":
          return await this.createTab(params, taskOwner, connection)
        case "close_tab":
          return await this.closeTab(params, taskOwner, connection)
        case "navigate":
          return await this.navigate(params)
        case "screenshot":
          return await this.screenshot(params)
        case "analyze_image":
          return await this.analyzeImage(params)
        case "analyze_image_fetch":
          return await this.analyzeImageFetch(params)

        // Page read tools
        case "get_visible_page_structure":
          if (!owner || Object.keys(params).length !== 2 || !Number.isSafeInteger(params.tabId) || params.tabId < 1 ||
              typeof params.origin !== "string" || params.origin.length > 300) {
            return codedToolError("SNAPSHOT_SCOPE_REQUIRED", "Page structure not authorized.")
          }
          return await visiblePageStructure(params.tabId, params.origin)
        case "get_page_text":
          if (connection?.native) {
            try {
              const nativeNavKey =
                typeof connection.navigationKey === "string" && connection.navigationKey
                  ? connection.navigationKey
                  : undefined
              return await this.getPageText(params, true, nativeNavKey)
            }
            catch { return {success:false,error:"PAGE_READ_UNAVAILABLE"} }
          }
          return await this.getPageText(
            params,
            false,
            connection?.readonlyTargetGuard && typeof connection.navigationKey === "string"
              ? connection.navigationKey
              : undefined,
          )
        case "get_page_html":
          return await this.getPageHTML(params)
        case "get_element_info":
          return await this.getElementInfo(params)

        // Page interaction tools
        case "click":
        case "dblclick":
          return await this.click(params, toolName === "dblclick" ? 2 : 1)
        case "type":
          return await this.typeText(params)
        case "fill_form":
          return await this.fillForm(params)
        case "scroll":
        case "scroll_to":
          if (connection?.native && Object.hasOwn(params, "deltaX")) {
            return await nativeHorizontalScroll(connection, params.tabId, params.deltaX)
          }
          return await this.scroll(params, connection)
        case "press_key":
          return await this.pressKey(params, connection)
        case "hover":
          return await this.hover(params)
        case "select_option":
          return await this.selectOption(params)
        case "drag_and_drop":
          return await this.dragAndDrop(params)

        // Advanced tools
        case "wait_for":
          return await this.waitFor(params, connection)
        case "evaluate":
          return await this.evaluate(params)
        case "upload_file":
          return await this.uploadFile(params)
        case "browser_download":
        case "download": // alias → browser_download (D18)
          return await this.browserDownload(params)
        case "downloads_find":
        case "downloads.find": // alias
          return await this.downloadsFind(params)

        default:
          return { success: false, error: `Unknown tool: ${toolName}` }
      }
    } catch (e: any) {
      const msg = e?.message || String(e)
      // These exact attach preflight refusals are our fixed infrastructure
      // messages. Direct CDP producers (analyze_image) bypass failInteractive:
      // keep its registered recoverable envelope rather than halt the turn.
      // No raw protocol/page wording or unknown prefix is normalized here.
      if (msg === "DEBUGGER_TARGET_UNAVAILABLE: debugger target availability could not be verified." ||
          msg === "DEBUGGER_OWNER_UNVERIFIED: existing debugger ownership could not be verified.") {
        return codedToolError("CDP_ATTACH_FAILED", msg, {
          refusal_code: msg.startsWith("DEBUGGER_TARGET_UNAVAILABLE:") ? "DEBUGGER_TARGET_UNAVAILABLE" : "DEBUGGER_OWNER_UNVERIFIED",
          suggested_action: "list_tabs",
        })
      }
      const m = /^([A-Z][A-Z0-9_]+):/.exec(msg)
      if (m) return { success: false, error: msg, data: { error_code: m[1] } }
      return { success: false, error: msg }
    }
  }

  // --- CDP helpers ---

  private async ensureAttached(tabId: number): Promise<void> {
    const inflight = this.attachInflight.get(tabId)
    if (inflight) return inflight
    if (this.attachedTabs.has(tabId)) return

    const sequence = this.attachSequence(tabId).finally(() => {
      // Success and refusal both release only this sequence; a later retry owns its own entry.
      if (this.attachInflight.get(tabId) === sequence) this.attachInflight.delete(tabId)
    })
    this.attachInflight.set(tabId, sequence)
    return sequence
  }

  private async attachSequence(tabId: number): Promise<void> {
    // Verify tab exists and is accessible
    try {
      // Retry up to 10 times with delay — tab URL may be blank during creation/navigation
      let tab: chrome.tabs.Tab | undefined
      for (let attempt = 0; attempt < 10; attempt++) {
        tab = await chrome.tabs.get(tabId)
        const url = tab.url || ""
        if (url && !url.startsWith("chrome-extension://") && !url.startsWith("chrome://") && url !== "about:blank") break
        if (attempt < 9) await new Promise(r => setTimeout(r, 500))
      }
      if (!tab) throw new Error(`Tab ${tabId} not found`)
      if (tab.url?.startsWith("chrome-extension://")) {
        throw new Error(`Cannot access a chrome-extension:// URL of different extension (tab ${tabId})`)
      }
      if (tab.url?.startsWith("chrome://")) {
        throw new Error(`Cannot access chrome:// URL (tab ${tabId})`)
      }
    } catch (e: any) {
      if (e.message.includes("Cannot access")) throw e
      // Tab might have been closed
      throw new Error(`TAB_NOT_FOUND: No tab with given id ${tabId}.`)
    }

    let target: chrome.debugger.TargetInfo | undefined
    try {
      const matches = (await chrome.debugger.getTargets()).filter(t => t.tabId === tabId)
      if (matches.length === 1) target = matches[0]
    } catch { /* unavailable metadata is not permission to attach */ }
    if (!target || typeof target.attached !== "boolean") {
      throw new Error("DEBUGGER_TARGET_UNAVAILABLE: debugger target availability could not be verified.")
    }
    if (target.attached) {
      // attached is not ownership. Chrome's sendCommand client lookup binds the
      // exact target AND extension ID; only this non-mutating command's success
      // proves our surviving session. Never detach or use attach as a harmless
      // ownership probe against an already occupied target.
      let owned = false
      try {
        const proof: any = await chrome.debugger.sendCommand({ tabId }, "Page.getFrameTree")
        owned = typeof proof?.frameTree?.frame?.id === "string" && proof.frameTree.frame.id.length > 0
      } catch { /* no raw protocol/page detail becomes trusted refusal text */ }
      if (!owned) throw new Error("DEBUGGER_OWNER_UNVERIFIED: existing debugger ownership could not be verified.")
    } else {
      // This observation and attach are not atomic. Chrome exposes no
      // compare-and-attach API; do not claim protection against a new owner
      // arriving in this window or add an automatic takeover/retry.
      try {
        await chrome.debugger.attach({ tabId }, "1.3")
      } catch (e: any) {
        throw new Error(`Debugger attach failed for tab ${tabId}: ${e.message}`)
      }
    }
    this.attachedTabs.add(tabId)
    try {
      await chrome.debugger.sendCommand({ tabId }, "Page.enable")
    } catch { /* original best-effort semantics; full sequence stays shared */ }
  }

  private async sendCdp(tabId: number, method: string, params?: any): Promise<any> {
    await this.ensureAttached(tabId)
    return chrome.debugger.sendCommand({ tabId }, method, params)
  }

  /**
   * Ensure debugger attachment and verify connection currency IMMEDIATELY before
   * dispatching the CDP command (eliminating any async attach gap, `R37-P0-01`).
   */
  private async sendCdpIfConnected(
    tabId: number,
    method: string,
    params: any,
    connection?: ToolConnection,
  ): Promise<{ dispatched: false } | { dispatched: true; result: any }> {
    if (connection && !connection.current()) return { dispatched: false }
    await this.ensureAttached(tabId)
    if (connection && !connection.current()) return { dispatched: false }
    const result = await chrome.debugger.sendCommand({ tabId }, method, params)
    return { dispatched: true, result }
  }

  /**
   * Strict validator for CDP `Input.dispatchKeyEvent` / `Input.dispatchMouseEvent`
   * acknowledgements: per CDP specification, successful input dispatch returns an
   * empty plain object `{}`. Any non-object or extra negative/contradictory field
   * (`success: false`, `dispatched: false`, `outcome_unknown: true`, `error`, etc.)
   * MUST fail closed as `OutcomeUnknown` (`R40-P0-02`).
   */
  private isValidCdpInputAck(v: unknown): boolean {
    if (!v || typeof v !== "object" || Array.isArray(v)) return false
    return Object.keys(v as Record<string, unknown>).length === 0
  }

  /**
   * Strict validator for CDP `Runtime.evaluate` (`returnByValue: true`) responses
   * returning a plain JS object. Uses closed allowlists on BOTH outer envelope and
   * nested RemoteObject so contradictory `result.type: "undefined"`, `result.subtype`,
   * or `result.outcome_unknown: true` fail closed as `OutcomeUnknown` (`R40-P0-02`, `R41-P0-02`).
   */
  private isValidCdpEvalAck(v: unknown): boolean {
    if (!v || typeof v !== "object" || Array.isArray(v)) return false
    const r = v as Record<string, unknown>
    if (!Object.keys(r).every((k) => k === "result")) return false
    const res = r.result
    if (!res || typeof res !== "object" || Array.isArray(res)) return false
    const resObj = res as Record<string, unknown>
    const ALLOWED_REMOTE_OBJECT_KEYS = new Set([
      "type",
      "value",
      "className",
      "description",
    ])
    // Require explicit `type: "object"` and plain-object metadata (`className === "Object"`,
    // `description === "Object"` when present) on `returnByValue: true` RemoteObjects so
    // contradictory envelopes (`className: "Array"`, `description: "Array(0)"`, missing `type`)
    // fail closed before authorizing any follow-up writes (`R42-P0-02`, `R47-P0-03`, `R48-P0-02`).
    if (!Object.keys(resObj).every((k) => ALLOWED_REMOTE_OBJECT_KEYS.has(k))) return false
    if (resObj.type !== "object") return false
    if ("className" in resObj && resObj.className !== undefined && resObj.className !== "Object") {
      return false
    }
    if ("description" in resObj && resObj.description !== undefined && resObj.description !== "Object") {
      return false
    }
    const val = resObj.value
    return Boolean(val && typeof val === "object" && !Array.isArray(val))
  }

  /**
   * CSP-safe selector existence probe via an injected *function* (never
   * new Function()/eval, which the page CSP can block). ISOLATED world first,
   * then MAIN — the same two-world dance as scriptingExecute, kept separate so
   * that helper's contract stays untouched.
   */
  private async scriptingProbeSelector(tabId: number, selector: string): Promise<boolean> {
    const probe = (sel: string) => !!document.querySelector(sel)
    let pageText = ""
    const run = async (world?: "MAIN"): Promise<boolean | undefined> => {
      const results = await chrome.scripting.executeScript({
        target: { tabId },
        injectImmediately: true,
        ...(world ? { world } : {}),
        func: probe,
        args: [selector],
      })
      const first = results?.[0] as ScriptingResult | undefined
      if (!first) return undefined
      if (first.error) {
        // Injection was blocked WITHOUT throwing — the shape hasUsableResult
        // warns about. It used to be dropped silently, so the caller reported
        // "no detail" (dual-review pi N2). Surface it as page text instead.
        pageText = String(first.error)
        return undefined
      }
      if (!("result" in first)) return undefined
      return first.result === true
    }
    try {
      const isolated = await run()
      if (isolated !== undefined) return isolated
    } catch (e) { pageText = String((e as any)?.message || e) }
    try {
      const main = await run("MAIN")
      if (main !== undefined) return main
    } catch (e) { pageText = String((e as any)?.message || e) }
    const err = new Error(probeFailureMessage("scripting", pageText))
    ;(err as any).pageText = pageText
    throw err
  }

  /**
   * Probe whether a selector currently exists, preferring CDP and falling back
   * to chrome.scripting (#554).
   *
   * A boolean DOM read needs no debugger, so the debugger path being
   * unavailable must not make this a dead end. When BOTH channels fail this
   * throws with the real reason attached — never let a transport failure reach
   * the caller disguised as "the element is not there".
   */
  private async probeSelectorExists(
    tabId: number,
    selector: string,
  ): Promise<{ exists: boolean; channel: "cdp" | "scripting" }> {
    let cdpErr: unknown = null
    try {
      const result = await this.sendCdp(tabId, "Runtime.evaluate", {
        // Safe interpolation: JSON.stringify produces a valid JS string literal.
        expression: `!!document.querySelector(${JSON.stringify(selector)})`,
        returnByValue: true,
      })
      // A page-side exception (an invalid selector makes querySelector throw)
      // arrives as exceptionDetails with no result.value. Folding that into
      // exists=false answered "the element is not there" for a broken selector
      // — and the new probe_channel field would have vouched for it. Treat it as
      // a channel failure so the real reason reaches the caller (dual-review
      // claude + pi, independently).
      if (result?.exceptionDetails) {
        const d = result.exceptionDetails
        // Page-controlled: a page can patch document.querySelector to raise any
        // wording it likes, so this must never reach `message` (see
        // probeFailureMessage). Diagnosis rides `pageText` → the data channel.
        const pageText = String(d?.exception?.description || d?.text || "")
        const err = new Error(probeFailureMessage("cdp", pageText))
        ;(err as any).pageText = pageText
        throw err
      }
      return { exists: result?.result?.value === true, channel: "cdp" }
    } catch (e) {
      cdpErr = e
    }
    try {
      return { exists: await this.scriptingProbeSelector(tabId, selector), channel: "scripting" }
    } catch (e: any) {
      const cdpMsg = String((cdpErr as any)?.message || cdpErr || "unknown")
      const err = new Error(
        `selector probe failed on both channels — cdp: ${cdpMsg}; scripting: ${String(e?.message || e)}`,
      )
      // Diagnosis rides the data channel; the message above stays page-free.
      ;(err as any).pageText = untrustedPageText((cdpErr as any)?.pageText, e?.pageText)
      throw err
    }
  }

  private async getOuterHTMLViaDom(tabId: number, selector?: string): Promise<PageReadSnapshot> {
    await this.ensureAttached(tabId)
    try {
      await chrome.debugger.sendCommand({ tabId }, "DOM.enable")
    } catch { /* ignore */ }

    const { root } = await this.sendCdp(tabId, "DOM.getDocument", {
      depth: -1,
      pierce: true,
    })
    if (!root?.nodeId) throw new Error("Could not retrieve DOM root")

    let nodeId = root.nodeId
    if (selector) {
      const result = await this.sendCdp(tabId, "DOM.querySelector", {
        nodeId: root.nodeId,
        selector,
      })
      if (!result.nodeId) return { content: "", url: root.documentURL }
      nodeId = result.nodeId
    }

    const { outerHTML } = await this.sendCdp(tabId, "DOM.getOuterHTML", { nodeId })
    return { content: String(outerHTML || "").substring(0, 500000), url: root.documentURL }
  }

  // Execute JS via chrome.scripting. ISOLATED world first (CSP-safe),
  // then MAIN world if ISOLATED had injection errors (some SPAs block ISOLATED).
  // Prefer CDP Runtime.evaluate (safeEvaluate) for X/Twitter — scripting can fail
  // with empty results or CSP while the debugger path still works.
  private async scriptingExecute(tabId: number, code: string, pageRead?: PageReadRequest, reportChannel?: (channel: PageReadChannel) => void): Promise<any> {
    // Detect simple read-only expressions — use direct DOM funcs, no new Function()
    const bodyTextExpr = code === "document.body?.innerText || ''"

    const hasUsableResult = (results: ScriptingResult[] | undefined): boolean => {
      if (!results || results.length === 0) return false
      const r = results[0]
      if (r?.error) return false
      // Chrome may return a frame entry with no result when injection is blocked
      // without throwing — treat as failure so callers can fall through.
      return "result" in r
    }

    // Strategy 1: ISOLATED world
    try {
      let results: ScriptingResult[] | undefined
      if (bodyTextExpr) {
        results = await chrome.scripting.executeScript({
          target: { tabId }, injectImmediately: true,
          func: () => document.body?.innerText || "",
        })
      } else if (pageRead) {
        results = await chrome.scripting.executeScript({
          target: { tabId }, injectImmediately: true,
          func: pageReadSnapshot,
          args: [pageRead],
        })
      } else {
        results = await chrome.scripting.executeScript({
          target: { tabId }, injectImmediately: true,
          func: (expr: string) => { return new Function(`return (${expr})`)() },
          args: [code],
        })
      }
      if (hasUsableResult(results)) { reportChannel?.("isolated"); return results![0].result }
    } catch { /* fall through to MAIN world */ }

    // Strategy 2: MAIN world (subject to page CSP — X/Twitter often blocks eval here)
    try {
      let results: ScriptingResult[] | undefined
      if (bodyTextExpr) {
        results = await chrome.scripting.executeScript({
          target: { tabId }, injectImmediately: true, world: "MAIN",
          func: () => document.body?.innerText || "",
        })
      } else if (pageRead) {
        results = await chrome.scripting.executeScript({
          target: { tabId }, injectImmediately: true, world: "MAIN",
          func: pageReadSnapshot,
          args: [pageRead],
        })
      } else {
        results = await chrome.scripting.executeScript({
          target: { tabId }, injectImmediately: true, world: "MAIN",
          func: (expr: string) => eval(expr),
          args: [code],
        })
      }
      if (hasUsableResult(results)) { reportChannel?.("main"); return results![0].result }
    } catch { /* fall through */ }

    throw new Error("Script injection failed in both ISOLATED and MAIN worlds")
  }

  private getTabId(params: Record<string, any>): number {
    if (params.tabId) return params.tabId
    throw new Error("TAB_ID_REQUIRED: tabId is required")
  }

  private async getTabUrl(tabId: number): Promise<string | undefined> {
    try {
      const tab = await chrome.tabs.get(tabId)
      return tab.url
    } catch {
      return undefined
    }
  }

  private async failInteractive(
    tabId: number,
    err: any,
    fallbackCode = "CDP_ATTACH_FAILED",
    extraData?: Record<string, unknown>,
  ): Promise<ToolResult> {
    const msg = String(err?.message || err || "")
    const url = await this.getTabUrl(tabId)
    const c = classifyInteractiveFailure(url, msg, fallbackCode)
    // Any page-controlled excerpt carried on the error goes to the DATA channel
    // only (#556). Reading it here rather than at each call site means every
    // failInteractive caller inherits the guarantee.
    const pageText = untrustedPageText((err as any)?.pageText)
    return codedToolError(c.error_code, msg, {
      suggested_action: c.suggested_action,
      tab_url: url || "",
      ...(pageText ? { page_text_untrusted: pageText } : {}),
      ...(extraData || {}),
    })
  }

  /** Combination C: text exclusive when present; else CSS. type may omit both (focus). */
  async resolveLocator(
    tabId: number,
    params: Record<string, any>,
    opts: { requireLocator: boolean; hitAttr?: string },
  ): Promise<
    | { ok: true; selector?: string; coords?: { x: number; y: number } }
    | { ok: false; result: ToolResult }
  > {
    const plan = planLocator(params)
    const hitAttr = opts.hitAttr || CLICK_HIT_ATTR
    if (plan.kind === "none") {
      if (!opts.requireLocator) return { ok: true }
      return {
        ok: false,
        result: codedToolError("SELECTOR_OR_TEXT_REQUIRED", "provide text or selector", {
          suggested_action: "provide_text_or_selector",
        }),
      }
    }
    if (plan.kind === "text") {
      const text = plan.text
      const exact = params.exact === true
      const expr = buildFindByTextExpression(text, exact, hitAttr)
      const start = Date.now()
      let match: TextMatchResult | null = null
      while (Date.now() - start < 3000) {
        try {
          const raw = await this.safeEvaluate(tabId, expr)
          match = (raw?.result?.value as TextMatchResult) || null
        } catch (e: any) {
          return { ok: false, result: await this.failInteractive(tabId, e) }
        }
        if (match && match.count === 1) break
        await new Promise((r) => setTimeout(r, 200))
      }
      const count = match?.count ?? 0
      const classification = classifyTextMatchCount(count)
      if (classification === "ELEMENT_NOT_FOUND") {
        return {
          ok: false,
          result: codedToolError("ELEMENT_NOT_FOUND", `no visible element matching text "${text}"`, {
            suggested_action: "refine_text_or_selector",
            user_hint_zh: `页面上找不到可见文字「${text}」。请换更准确的文案或 CSS selector。`,
            text,
          }),
        }
      }
      if (classification === "ELEMENT_AMBIGUOUS") {
        const preview = (match?.matches || [])
          .slice(0, 5)
          .map((m, i) => `${i + 1}.${m.tag}「${(m.text || "").slice(0, 40)}」`)
          .join("；")
        return {
          ok: false,
          result: codedToolError("ELEMENT_AMBIGUOUS", `${count} elements match text "${text}"`, {
            suggested_action: "disambiguate_selector_or_exact_text",
            user_hint_zh: `页面上有 ${count} 处匹配「${text}」，无法安全自动点击。${preview ? ` 候选：${preview}` : ""}`,
            count,
            matches: match?.matches?.slice(0, 5),
          }),
        }
      }
      const m0 = match?.matches?.[0]
      if (m0 && typeof m0.x === "number" && typeof m0.y === "number") {
        return { ok: true, coords: { x: m0.x, y: m0.y }, selector: `[${hitAttr}="1"]` }
      }
      return { ok: true, selector: `[${hitAttr}="1"]` }
    }
    const selector = plan.selector
    const syntaxProbe = `(()=>{try{document.querySelector(${selectorJsLiteral(selector)});return{ok:true}}catch(e){return{ok:false,name:e&&e.name,message:String(e&&e.message||e)}}})()`
    try {
      const probed = await this.safeEvaluate(tabId, syntaxProbe)
      const pv = probed?.result?.value
      if (pv && pv.ok === false) {
        // #556: `pv.message` is not our text — the page can patch querySelector to
        // throw any wording, and Chrome's own message quotes the caller-supplied
        // selector (so agent-supplied text would echo too). Use our own wording;
        // the page's text goes to the data channel only.
        const pageText = untrustedPageText(pv.message)
        return {
          ok: false,
          result: codedToolError(
            "INVALID_SELECTOR",
            "the page rejected the selector syntax (is not a valid selector)",
            {
              suggested_action: "refine_text_or_selector",
              ...(pageText ? { page_text_untrusted: pageText } : {}),
            },
          ),
        }
      }
    } catch (e: any) {
      return { ok: false, result: await this.failInteractive(tabId, e) }
    }
    try {
      await this.waitForSelector(tabId, selector, 3000)
      const coords = await this.getElementCenter(tabId, selector)
      return { ok: true, selector, coords }
    } catch (e: any) {
      return { ok: false, result: await this.failInteractive(tabId, e, "ELEMENT_NOT_FOUND") }
    }
  }

  private async mouseClickAt(
    tabId: number,
    coords: { x: number; y: number },
    clickCount: number,
  ): Promise<void> {
    await this.sendCdp(tabId, "Input.dispatchMouseEvent", {
      type: "mouseMoved",
      x: coords.x,
      y: coords.y,
    })
    await new Promise((r) => setTimeout(r, 50))
    await this.sendCdp(tabId, "Input.dispatchMouseEvent", {
      type: "mousePressed",
      x: coords.x,
      y: coords.y,
      button: "left",
      buttons: 1,
      clickCount,
    })
    await this.sendCdp(tabId, "Input.dispatchMouseEvent", {
      type: "mouseReleased",
      x: coords.x,
      y: coords.y,
      button: "left",
      buttons: 0,
      clickCount,
    })
  }

  // --- Tab tools ---

  private async listTabs(): Promise<ToolResult> {
    const tabs = await chrome.tabs.query({})
    return {
      success: true,
      data: tabs.map(t => ({
        id: t.id,
        url: t.url,
        title: t.title,
        active: t.active,
        windowId: t.windowId,
        index: t.index,
        pinned: t.pinned,
        status: t.status,
      })),
    }
  }

  private async createTab(params: Record<string, any>, owner?: TaskTabOwner, connection?: ToolConnection,
    article?: {windowId:number; review:ArticleReview}): Promise<ToolResult> {
    const preDenied: ToolResult = { success:false, dispatched:false, proven_not_dispatched:true, error:"TASK_TAB_UNVERIFIED" }
    const denied: ToolResult = { success:false, dispatched:true, outcome_unknown:true, error:"TASK_TAB_UNVERIFIED" }
    const creating = !!owner && params.keep_open !== true
    if (connection?.native && (!creating || !connection.current() || !chrome.tabs.onActivated)) return preDenied
    if (params.task_window === true) {
      if (!connection?.native || connection.outbound || !owner || article || !params.requested_url) return preDenied
      return taskWindows.open(params.url, owner, connection.current, id => this.waitForTabLoad(id,12_000))
    }
    // Chrome can emit activation before the create callback. Keep only the
    // IDs seen during that callback, then let the normal adoption listener
    // protect the claim while waiting for navigation and fingerprinting.
    const early = new Set<number>()
    const activated = ({tabId}: chrome.tabs.TabActiveInfo) => { early.add(tabId) }
    if (creating && params.active === false) chrome.tabs.onActivated?.addListener(activated)
    let tab: chrome.tabs.Tab
    try {
      tab = await chrome.tabs.create({
        url: params.url || "about:blank",
        active: params.active !== false,
        ...(article ? {windowId:article.windowId} : {}),
      })
    } catch {
      return denied
    } finally {
      if (creating && params.active === false) chrome.tabs.onActivated?.removeListener(activated)
    }
    const token = creating && owner && tab.id ? this.taskTabs.created(tab.id, owner) : undefined
    if (token && tab.id && (early.has(tab.id) || (params.active === false && tab.active))) this.taskTabs.adopt(tab.id)
    if (article && connection?.native && owner && token && tab.id) {
      return this.finishArticle(tab.id, token, owner, connection, params.url, article)
    }
    // chrome.tabs.create often returns before navigation finishes (thread 1snvlv:
    // {id, url:"", title:""} → model called wait_for({tabId}) and hit schema/runtime mismatch).
    let updated = tab
    if (params.wait_for_load !== false && tab.id) {
      // Cap under companion WS 15s so a hung page still returns {id} instead of
      // "Tool execution timeout: create_tab" with no tab id (runtime adversary).
      await this.waitForTabLoad(tab.id, 12_000)
      updated = await chrome.tabs.get(tab.id)
    }
    const target = token && updated.id && updated.id === tab.id
      ? await browserSiteTarget(updated.id, updated.url || updated.pendingUrl) : undefined
    const claim = target && token ? { token, target } : undefined
    if (connection?.native) {
      const paramNavV2 = params.param_nav_v2 === true && connection.supportsV2?.("param_nav_v2") === true
      let urlMatches = updated.url === params.url && claim?.target.url === params.url
      if (paramNavV2 && claim) {
        try {
          const parsedReq = new URL(params.url)
          urlMatches = updated.url === params.url && claim.target.origin === parsedReq.origin && claim.target.path === parsedReq.pathname
        } catch {
          urlMatches = false
        }
      }
      // Do not forward a redirect URL, raw query, fragment or page title.
      if (!claim || !connection.current() || updated.pendingUrl || updated.incognito || updated.active || !urlMatches) {
        if (tab.id && token) this.taskTabs.forget(tab.id)
        return tab.id ? { ...denied, tab_id: tab.id } : denied
      }
      if (paramNavV2) {
        return {
          success: true,
          dispatched: true,
          data: {
            id: updated.id,
            url: claim.target.url,
            display_url: claim.target.display_url,
            has_query: claim.target.has_query,
            task_tab: claim,
            dispatched: "create_tab",
          },
        }
      }
      return {
        success: true,
        dispatched: true,
        data: { id: updated.id, url: params.url, task_tab: claim, dispatched: "create_tab" },
      }
    }
    return { success: true, data: { id: updated.id, url: updated.url, title: updated.title,
      ...(claim ? { task_tab: claim } : {}) } }
  }

  // A document is intended to remain open for the user. Keep the claim through
  // both address checks. A redirect, takeover or uncertain ownership transfers
  // it to manual care until onRemoved; never inspect or close a redirected site.
  private async finishArticle(id:number, token:string, owner:TaskTabOwner, connection:ToolConnection,
    url:string, article:{windowId:number;review:ArticleReview}):Promise<ToolResult> {
    const retained: ToolResult = {success:false,error:"TASK_TAB_RETAINED",tab_id:id}
    try {
      await this.waitForTabLoad(id,12_000)
      const tab = await chrome.tabs.get(id)
      if (!connection.current() || tab.id !== id || tab.url !== url || tab.windowId !== article.windowId ||
          tab.pendingUrl || tab.incognito || tab.active || tab.discarded || tab.status !== "complete") return retained
      const target = await browserSiteTarget(id,tab.url)
      if (!target || target.url !== url || !connection.current()) return retained
      if (await article.review(id) && connection.current() && this.taskTabs.owns(id,token,owner)) {
        return { success: true, dispatched: true, data: { id, url } }
      }
      // The initial, exact navigation key is mandatory. The shared cleanup
      // guard also refuses edits, active captures, pins and user adoption.
      const closed = await this.taskTabs.close(id, {token,navigation_key:target.navigation_key,automatic:true},
        owner, connection.current, {windowId:article.windowId,url})
      return closed.success ? {success:false,dispatched:true,error:"TASK_TAB_ROLLED_BACK",tab_id:id} : retained
    } catch { return retained }
    finally { this.taskTabs.adopt(id) }
  }

  private async closeTab(params: Record<string, any>, owner?: TaskTabOwner, connection?: ToolConnection): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    if (connection?.native && (!owner || params.__task_tab_cleanup?.automatic !== true)) {
      return {success:false,error:"TASK_TAB_UNVERIFIED"}
    }
    const v1Native =
      connection?.native &&
      typeof connection.supportsV2 === "function" &&
      !connection.supportsV2("receipt_v2")
    if (params.__task_tab_cleanup !== undefined) {
      const result = await this.taskTabs.close(tabId, params.__task_tab_cleanup, owner, connection?.current)
      if (result.success) {
        this.attachedTabs.delete(tabId)
        if (v1Native) return { success: true }
      }
      return result
    }
    await chrome.tabs.remove(tabId)
    this.taskTabs.forget(tabId)
    this.attachedTabs.delete(tabId)
    if (v1Native) return { success: true }
    return { success: true, data: { dispatched: "close_tab", closed: true, tabId } }
  }

  private async navigateWithWait(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    if (!params.url) throw new Error("url is required")

    const tab = await chrome.tabs.update(tabId, { url: params.url })

    // Wait for page load unless explicitly skipped
    if (params.wait_for_load !== false && tab.id) {
      await this.waitForTabLoad(tab.id)
      const updated = await chrome.tabs.get(tab.id)
      return { success: true, data: { id: updated.id, url: updated.url, title: updated.title } }
    }

    return { success: true, data: { id: tab.id, url: tab.url, title: tab.title } }
  }

  /** Wait for a tab to finish loading */
  private waitForTabLoad(tabId: number, timeoutMs = 30000): Promise<void> {
    return new Promise((resolve) => {
      const start = Date.now()
      const maxWait = timeoutMs > 0 ? timeoutMs : 30000
      let done = false
      const finish = () => {
        if (done) return
        done = true
        chrome.tabs.onUpdated.removeListener(listener)
        resolve()
      }

      const check = async () => {
        if (done) return
        try {
          const tab = await chrome.tabs.get(tabId)
          if (tab.status === "complete") return finish()
        } catch { return finish() } // tab closed
        if (Date.now() - start > maxWait) return finish()
        setTimeout(check, 300)
      }

      // Also listen for onUpdated in case the tab hasn't started loading yet
      const listener = (updatedTabId: number, changeInfo: chrome.tabs.TabChangeInfo) => {
        if (updatedTabId === tabId && changeInfo.status === "complete") finish()
      }
      chrome.tabs.onUpdated.addListener(listener)

      // Fallback: poll check
      setTimeout(check, 300)

      // Cleanup listener after maxWait
      setTimeout(finish, maxWait)
    })
  }

  private async navigate(params: Record<string, any>): Promise<ToolResult> {
    return this.navigateWithWait(params)
  }

  private async screenshot(params: Record<string, any>): Promise<ToolResult> {
    let tabId = params.tabId
    if (!tabId) {
      // ADR-015: multi-agent forbids silent active-tab fallback
      if (params.__require_tab_id || params.forbid_active_tab_fallback) {
        throw new Error("TAB_ID_REQUIRED: explicit tabId required (multi-agent mode)")
      }
      const [activeTab] = await chrome.tabs.query({ active: true, currentWindow: true })
      // pi: this path had no code → default bucket non_recoverable → halt, even though
      // "there is no tab to analyse" is plainly recoverable. Prefix a REGISTERED code so
      // executeInner's "^([A-Z_]+):" parsing sets data.error_code.
      if (!activeTab?.id) throw new Error("TAB_ID_REQUIRED: No active tab found")
      tabId = activeTab.id
    }

    const tab = await chrome.tabs.get(tabId)

    // Try CDP screenshot first (full page, high quality)
    try {
      const result = await this.sendCdp(tabId, "Page.captureScreenshot", {
        format: "jpeg",
        quality: 80,
      })
      let width = 0, height = 0
      try {
        const metrics = await this.sendCdp(tabId, "Page.getLayoutMetrics")
        width = metrics.cssVisualViewport?.clientWidth || 0
        height = metrics.cssVisualViewport?.clientHeight || 0
      } catch { /* ignore */ }
      return {
        success: true,
        data: { image_base64: result.data, width, height, url: tab.url, title: tab.title },
      }
    } catch {
      // Fallback: captureVisibleTab is viewport-only and always captures the
      // *active* tab of a window — never use it when that would be a different tab.
      const [activeTab] = await chrome.tabs.query({ active: true, currentWindow: true })
      if (!activeTab?.id || activeTab.id !== tabId) {
        return {
          success: false,
          error:
            `SCREENSHOT_FALLBACK_TAB_MISMATCH: CDP failed for tab ${tabId} and active tab is ` +
            `${activeTab?.id ?? "none"} — refusing captureVisibleTab of the wrong tab`,
        }
      }
      const dataUrl = await chrome.tabs.captureVisibleTab(activeTab.windowId, { format: "jpeg", quality: 80 })
      const base64 = dataUrl.replace(/^data:image\/\w+;base64,/, "")
      return {
        success: true,
        data: { image_base64: base64, width: tab.width || 0, height: tab.height || 0, url: tab.url, title: tab.title },
      }
    }
  }

  private async analyzeImage(params: Record<string, any>): Promise<ToolResult> {
    let tabId = params.tabId
    const selector = params.selector

    if (!selector) {
      // #559: coded so the level does not depend on wording (default bucket is
      // non_recoverable → whole-turn halt). SELECTOR_OR_TEXT_REQUIRED is already
      // registered recoverable and is the established code for a missing locator.
      return codedToolError("SELECTOR_OR_TEXT_REQUIRED", "selector is required for analyze_image", {
        suggested_action: "refine_text_or_selector",
      })
    }

    if (!tabId) {
      if (params.__require_tab_id || params.forbid_active_tab_fallback) {
        throw new Error("TAB_ID_REQUIRED: explicit tabId required (multi-agent mode)")
      }
      const [activeTab] = await chrome.tabs.query({ active: true, currentWindow: true })
      if (!activeTab?.id) throw new Error("TAB_ID_REQUIRED: No active tab found")
      tabId = activeTab.id
    }

    const tab = await chrome.tabs.get(tabId)

    // Extract image data from the element via CDP
    // Uses Canvas to handle both same-origin and cross-origin images
    const extractResult = await this.sendCdp(tabId, "Runtime.evaluate", {
      expression: `
        (function() {
          const el = document.querySelector(${JSON.stringify(selector)});
          // Token, not a message: this object is page-rewritable (#556).
          if (!el) return { fail: "missing", detail: "" };

          // For <img> elements
          if (el.tagName === "IMG") {
            try {
              const canvas = document.createElement("canvas");
              canvas.width = el.naturalWidth || el.width;
              canvas.height = el.naturalHeight || el.height;
              const ctx = canvas.getContext("2d");
              ctx.drawImage(el, 0, 0);
              const dataUrl = canvas.toDataURL("image/jpeg", 0.8);
              return {
                base64: dataUrl.replace(/^data:image\\/\\w+;base64,/, ""),
                width: canvas.width,
                height: canvas.height,
                src: el.src || "",
                alt: el.alt || ""
              };
            } catch (e) {
              // Cross-origin image tainted the canvas. Signal the background to
              // fetch the raw bytes directly — host_permissions: <all_urls> lets
              // the service worker bypass page CORS / canvas taint.
              const src = el.currentSrc || el.src || "";
              // Return a reason TOKEN + raw detail only — never a message: this runs in
              // the page MAIN world, so any wording written here is page-rewritable (#556).
              if (!src) return { fail: "extract", detail: String((e && e.message) || e).slice(0, 300) };
              return {
                fetchSrc: src,
                width: el.naturalWidth || el.width || 0,
                height: el.naturalHeight || el.height || 0,
                alt: el.alt || ""
              };
            }
          }

          // For <canvas> elements
          if (el.tagName === "CANVAS") {
            const dataUrl = el.toDataURL("image/jpeg", 0.8);
            return {
              base64: dataUrl.replace(/^data:image\\/\\w+;base64,/, ""),
              width: el.width,
              height: el.height,
              src: "",
              alt: ""
            };
          }

          // For <video> elements — capture current frame
          if (el.tagName === "VIDEO") {
            const canvas = document.createElement("canvas");
            canvas.width = el.videoWidth || el.width;
            canvas.height = el.videoHeight || el.height;
            const ctx = canvas.getContext("2d");
            ctx.drawImage(el, 0, 0);
            const dataUrl = canvas.toDataURL("image/jpeg", 0.8);
            return {
              base64: dataUrl.replace(/^data:image\\/\\w+;base64,/, ""),
              width: canvas.width,
              height: canvas.height,
              src: el.src || "",
              alt: ""
            };
          }

          // For SVG or other elements — render to Canvas via foreignObject
          try {
            const rect = el.getBoundingClientRect();
            const canvas = document.createElement("canvas");
            canvas.width = rect.width;
            canvas.height = rect.height;
            const ctx = canvas.getContext("2d");
            const svg = new XMLSerializer().serializeToString(el);
            const img = new Image();
            const blob = new Blob([svg], { type: "image/svg+xml" });
            const url = URL.createObjectURL(blob);
            return new Promise((resolve) => {
              img.onload = () => {
                ctx.drawImage(img, 0, 0);
                URL.revokeObjectURL(url);
                const dataUrl = canvas.toDataURL("image/jpeg", 0.8);
                resolve({
                  base64: dataUrl.replace(/^data:image\\/\\w+;base64,/, ""),
                  width: canvas.width,
                  height: canvas.height,
                  src: "",
                  alt: el.getAttribute("aria-label") || ""
                });
              };
              img.onerror = () => resolve({ fail: "render", detail: "" });
              img.src = url;
            });
          } catch (e) {
            return { fail: "render", detail: String((e && e.message) || e).slice(0, 300) };
          }
        })()
      `,
      returnByValue: true,
      awaitPromise: true,
    })

    const data = extractResult?.result?.value
    if (!data) {
      // #559: coded (see E1 rationale).
      return codedToolError("IMAGE_EXTRACT_FAILED", "Failed to extract image data", {
        suggested_action: "get_page_text",
      })
    }
    // Canvas extract failed with a fetchSrc fallback (taint / no draw path).
    // Handle data:/blob: HERE (after CDP returns — never inside the page expr):
    //   data:  → decode inline (mime allowlist + 6 MiB) → type:canvas. NEVER fetch_required.
    //   blob:  → clear error (page-scoped; not SW-fetchable). NOT fetch_required.
    //   http(s) cross-origin → fetch_required for companion IMAGE_FETCH_GATE (§6.1).
    if (data.fetchSrc) {
      // Pure helper (unit-tested) — keeps CDP expression free of data: decode logic.
      const promoted = promoteFetchSrc(String(data.fetchSrc || ""))
      const dimW = sanitizeImageDim(data.width)
      const dimH = sanitizeImageDim(data.height)
      if (promoted.kind === "canvas") {
        return {
          success: true,
          data: {
            type: "canvas",
            image_base64: promoted.image_base64,
            width: dimW,
            height: dimH,
            // Never put the multi-KB data: payload into url; short placeholder only.
            url: `data:${promoted.mime};base64,…`,
            title: tab.title,
            alt_text: data.alt || "",
            selector,
          },
        }
      }
      if (promoted.kind === "error") {
        return {
          success: false,
          error: promoted.error,
          data: {
            error_code: promoted.error_code,
            // pi: 这些成因（mime/体积/blob）与选择器无关 —— 别给 refine 建议。
            suggested_action: "get_page_text",
            mime: promoted.mime,
            byte_len: promoted.byte_len,
          },
        }
      }
      return {
        success: true,
        data: {
          type: "fetch_required",
          candidate_url: promoted.candidate_url,
          width: dimW,
          height: dimH,
          title: tab.title,
          alt_text: data.alt || "",
          selector,
        },
      }
    }
    if (data.fail || data.error) {
      // #556 (structural). The injected expression runs in the PAGE main world, so
      // ANY string it returns is page-rewritable — including "our own wording" we
      // might write inside that expression. (dual-review pi reproduced exactly that:
      // a one-line page-side Proxy replaced the whole returned object, so the
      // previous literal-based fix was ineffective.) Hence: never use a
      // page-returned STRING as the message. The page value is only allowed to
      // SELECT among literals that live HERE, in extension code; everything else
      // rides the data channel.
      // #559: the token now selects BOTH the code and the wording; both live here.
      // Codes are registered recoverable in companion/src/security.ts, so the level
      // no longer falls into the default (non_recoverable → whole-turn halt) bucket.
      // suggested_action 随成因走（pi）：「渲染/取像素失败」与选择器无关，劝人重刷
      // 选择器是误导；只有真正的位置失败才该给 refine_text_or_selector。
      const mapped =
        data.fail === "render"
          ? { code: "IMAGE_RENDER_FAILED", wording: "Cannot render element", action: "get_page_text" }
          : data.fail === "extract"
            ? {
                code: "IMAGE_EXTRACT_FAILED",
                wording: "Cannot extract image (cross-origin, no src)",
                action: "get_page_text",
              }
            : data.fail === "missing"
              // Reuses the registered locator-miss code — semantically exact, and it
              // also feeds the same-tool-guard pivot path for a bad selector.
              ? { code: "ELEMENT_NOT_FOUND", wording: "Element not found", action: "refine_text_or_selector" }
              : {
                  code: "IMAGE_EXTRACT_FAILED",
                  wording: "Image element could not be captured",
                  action: "get_page_text",
                }
      // `data.detail` / `data.error` both come from the page world — data channel only.
      const pageText = untrustedPageText(data.detail, data.error)
      return codedToolError(mapped.code, mapped.wording, {
        suggested_action: mapped.action,
        ...(pageText ? { page_text_untrusted: pageText } : {}),
      })
    }

    // pi（#559 第三条最尖锐形态）：注入表达式在**页面主世界**执行，页面可让返回值为
    // `{}` / `5` / `"str"` / `[]` —— 那样 data.base64 是 undefined，工具却报成功，
    // 模型可能据此声称「已经看过图」。所以成功必须先过形状校验。
    // pi 追加：退化画布（naturalWidth/width 均为 0 → 0×0 canvas）的 toDataURL() 返回
    // `"data:,"`，注入表达式的 `^data:image/w+;base64,` 替换不命中 → base64 变成
    // `"data:,"` 这个**非空字符串**，仍然「成功但没有可用的图」。故同时拒掉以 `data:` 开头的。
    if (
      typeof data.base64 !== "string" ||
      data.base64.length === 0 ||
      data.base64.startsWith("data:")
    ) {
      return codedToolError("IMAGE_EXTRACT_FAILED", "Image element could not be captured", {
        suggested_action: "get_page_text",
      })
    }

    // Path A — same-origin canvas (bytes already in the page; screenshot already
    // captures these pixels, so this adds zero exfiltration capability → ungated).
    return {
      success: true,
      data: {
        type: "canvas",
        image_base64: data.base64,
        width: data.width,
        height: data.height,
        url: data.src || tab.url,
        title: tab.title,
        alt_text: data.alt || "",
        selector,
      },
    }
  }

  /** Phase 2 of the analyze_image gate (§6.1.3): the companion has approved the
   *  candidate URL via IMAGE_FETCH_GATE. Fetch the raw bytes from the service
   *  worker (host_permissions bypasses page CORS for the now-approved URL) and
   *  return base64 so the adapter's VISION_TOOLS post-processing can run. */
  private async analyzeImageFetch(params: Record<string, any>): Promise<ToolResult> {
    const candidateUrl = String(params?.candidate_url || "")
    if (!candidateUrl) {
      return codedToolError(
        "SELECTOR_OR_TEXT_REQUIRED",
        "candidate_url is required for analyze_image_fetch",
        { suggested_action: "refine_text_or_selector" },
      )
    }
    let title = "fetched image"
    try {
      if (params.tabId != null) {
        const tab = await chrome.tabs.get(Number(params.tabId))
        if (tab?.title) title = tab.title
      }
    } catch {
      /* tab metadata is best-effort only */
    }
    try {
      const { base64 } = await fetchImageAsBase64(candidateUrl)
      return {
        success: true,
        data: {
          type: "canvas",
          image_base64: base64,
          width: Number(params.width) || 0,
          height: Number(params.height) || 0,
          url: candidateUrl,
          title,
          alt_text: String(params.alt_text || ""),
          selector: String(params.selector || ""),
        },
      }
    } catch (e: any) {
      // #556 (7th site): `candidateUrl` is caller/page-derived, and `e.message` can
      // embed page-controlled text (e.g. the MIME echo out of fetchImageAsBase64).
      // Own wording + untrusted parts on the data channel only.
      const pageText = untrustedPageText(candidateUrl, (e as any)?.message || e)
      // N5 (pi): the plain message lost the substrings ("429"/"503"/"timeout") that used
      // to make this recoverable, so it silently became non_recoverable → halt. Use a
      // coded error instead: classification then depends on the CODE, not on wording.
      return codedToolError(
        "IMAGE_FETCH_FAILED",
        "analyze_image_fetch failed",
        {
          suggested_action: "get_page_text",
          ...(pageText ? { page_text_untrusted: pageText } : {}),
        },
      )
    }
  }

  // Safe JS execution: CDP Runtime.evaluate first (not subject to page CSP the same
  // way chrome.scripting MAIN/eval is — critical for x.com). Scripting is fallback.
  private async safeEvaluate(tabId: number, expression: string, pageRead?: PageReadRequest, reportChannel?: (channel: PageReadChannel) => void): Promise<any> {
    try {
      const cdp = await this.sendCdp(tabId, "Runtime.evaluate", {
        expression,
        returnByValue: true,
        awaitPromise: true,
      })
      // Surface page exceptions instead of silently returning null (agent mislabels as CSP).
      // #556: but the text here is PAGE-CONTROLLED — it must not enter `message`
      // (see pageExceptionError); it rides `pageText` to the data channel instead.
      if (cdp?.exceptionDetails) {
        const text = String(
          cdp.exceptionDetails?.exception?.description ||
            cdp.exceptionDetails?.text ||
            "",
        )
        throw pageExceptionError("Runtime.evaluate raised a page exception", text)
      }
      reportChannel?.("cdp")
      return cdp
    } catch (cdpErr: any) {
      // Fallback to chrome.scripting only when CDP attach/evaluate truly failed
      try {
        const result = await this.scriptingExecute(tabId, expression, pageRead, reportChannel)
        return { result: { value: result } }
      } catch (scriptErr: any) {
        // Both channels failed. The messages themselves are already ours (CDP
        // attach text, or our own literals) — only the page texts are untrusted,
        // and they go to the data channel.
        const err = pageExceptionError(
          `${cdpErr?.message || cdpErr}; scripting fallback: ${scriptErr?.message || scriptErr}`,
        )
        const text = untrustedPageText((cdpErr as any)?.pageText, (scriptErr as any)?.pageText)
        if (text) err.pageText = text
        throw err
      }
    }
  }

  // --- Page read tools ---

  private pageReadDependencies(): PageReadDependencies {
    return {
      tab: id => chrome.tabs.get(id),
      evaluate: (id, expression, htmlRead, reportChannel) => this.safeEvaluate(id, expression, htmlRead, reportChannel),
      outerHtml: (id, selector) => this.getOuterHTMLViaDom(id, selector),
      sanitizer: this.sanitizer,
    }
  }

  private async getPageText(
    params: Record<string, any>,
    isolated = false,
    guardedNavKey?: string,
  ): Promise<ToolResult> {
    const deps = this.pageReadDependencies()
    const assertGuardedTarget = async (tabId: number): Promise<string> => {
      let liveTab: chrome.tabs.Tab | undefined
      try {
        liveTab = await chrome.tabs.get(tabId)
      } catch {
        throw new Error("TARGET_CHANGED")
      }
      if (
        !liveTab ||
        liveTab.id !== tabId ||
        liveTab.incognito ||
        liveTab.discarded === true ||
        liveTab.pendingUrl ||
        !liveTab.url
      ) {
        throw new Error("TARGET_CHANGED")
      }
      if (guardedNavKey) {
        const verified = await verifyLiveBrowserSiteTarget(tabId, liveTab.url)
        if (
          !verified ||
          verified.target.navigation_key !== guardedNavKey ||
          getBrowserDocumentGeneration(tabId) !== verified.generation
        ) {
          throw new Error("TARGET_CHANGED")
        }
      }
      return liveTab.url
    }
    if (isolated) {
      // Ordinary native reads MUST ALSO pin `documentId` + `navigation_key` AND pass
      // `expectedUrl` into `pageReadSnapshot` so an SPA route shift immediately before
      // execution can NEVER access the replacement document's `innerText` (`R51-P1-06`).
      deps.evaluate = async (tabId, _expression, request, report) => {
        const verifiedHref = await assertGuardedTarget(tabId)
        const probeRows = await chrome.scripting.executeScript({
          target: { tabId, frameIds: [0] },
          world: "ISOLATED",
          func: () => location.href,
        })
        const prow = Array.isArray(probeRows) && probeRows.length === 1 ? probeRows[0] : undefined
        if (
          !prow ||
          prow.frameId !== 0 ||
          typeof prow.documentId !== "string" ||
          !prow.documentId ||
          typeof prow.result !== "string" ||
          !prow.result ||
          prow.result !== verifiedHref
        ) {
          throw new Error("TARGET_CHANGED")
        }
        if (guardedNavKey) {
          const probeSite = await browserSiteTarget(tabId, prow.result)
          if (!probeSite || probeSite.navigation_key !== guardedNavKey) {
            throw new Error("TARGET_CHANGED")
          }
        }
        await assertGuardedTarget(tabId)
        const guardedReq = request
          ? { ...request, expectedUrl: prow.result }
          : { kind: "text" as const, expectedUrl: prow.result }
        const rows = await chrome.scripting.executeScript({
          target: { tabId, documentIds: [prow.documentId] },
          world: "ISOLATED",
          func: pageReadSnapshot,
          args: [guardedReq],
        })
        const srow = Array.isArray(rows) && rows.length === 1 ? rows[0] : undefined
        const val = srow?.result as { content?: unknown; url?: unknown; targetChanged?: unknown } | undefined
        if (val?.targetChanged === true) {
          throw new Error("TARGET_CHANGED")
        }
        if (
          !srow ||
          srow.frameId !== 0 ||
          srow.documentId !== prow.documentId ||
          !val ||
          typeof val !== "object" ||
          typeof val.content !== "string" ||
          val.url !== prow.result
        ) {
          throw new Error("PAGE_READ_INVALID_RESULT")
        }
        report("isolated")
        return { result: { value: val } }
      }
    } else if (guardedNavKey) {
      // Carry the originating document guard through EVERY async step (document-bound
      // ISOLATED scripting preferred; CDP fallback re-verifies AFTER `ensureAttached`/
      // `Page.enable` right BEFORE `Runtime.evaluate`, and NEVER falls back to unguarded
      // scripting on `TARGET_CHANGED`, `R49-P1-10`).
      deps.evaluate = async (tabId, expression, request, report) => {
        const verifiedHref = await assertGuardedTarget(tabId)
        // Prefer document-bound ISOLATED scripting when available: probe `documentId` +
        // verify `navigation_key` before executing `pageReadSnapshot` bound strictly to
        // `documentIds: [boundDocumentId]` AND synchronous `expectedUrl` check inside
        // `pageReadSnapshot` before touching DOM content (`R49-P1-10`, `R50-P1-06`).
        if (typeof chrome.scripting?.executeScript === "function") {
          let boundDocId: string | undefined
          let probeHref: string | undefined
          let probeReturnedHref = false
          try {
            const probeRows = await chrome.scripting.executeScript({
              target: { tabId, frameIds: [0] },
              world: "ISOLATED",
              func: () => location.href,
            })
            const row = Array.isArray(probeRows) && probeRows.length === 1 ? probeRows[0] : undefined
            if (
              row &&
              row.frameId === 0 &&
              typeof row.documentId === "string" &&
              row.documentId.length > 0 &&
              typeof row.result === "string" &&
              row.result.length > 0
            ) {
              probeReturnedHref = true
              const probeSite = await browserSiteTarget(tabId, row.result)
              if (!probeSite || probeSite.navigation_key !== guardedNavKey || row.result !== verifiedHref) {
                throw new Error("TARGET_CHANGED")
              }
              boundDocId = row.documentId
              probeHref = row.result
            }
          } catch (e: any) {
            if (e?.message === "TARGET_CHANGED") throw e
          }
          if (boundDocId && probeHref) {
            await assertGuardedTarget(tabId)
            const guardedReq = request ? { ...request, expectedUrl: probeHref } : { kind: "text" as const, expectedUrl: probeHref }
            let snapRows: any
            try {
              snapRows = await chrome.scripting.executeScript({
                target: { tabId, documentIds: [boundDocId] },
                world: "ISOLATED",
                func: pageReadSnapshot,
                args: [guardedReq],
              })
            } catch {
              /* fall through to guarded CDP path only after re-verifying target */
            }
            const srow = Array.isArray(snapRows) && snapRows.length === 1 ? snapRows[0] : undefined
            const val = srow?.result as { content?: unknown; url?: unknown; targetChanged?: unknown } | undefined
            if (val?.targetChanged === true) {
              throw new Error("TARGET_CHANGED")
            }
            if (
              srow &&
              srow.frameId === 0 &&
              srow.documentId === boundDocId &&
              val &&
              typeof val === "object" &&
              typeof val.content === "string" &&
              val.url === probeHref
            ) {
              report("isolated")
              return { result: { value: val } }
            }
          } else if (probeReturnedHref) {
            throw new Error("TARGET_CHANGED")
          }
        }
        // Guarded CDP path: verify target BEFORE `ensureAttached`, AFTER `ensureAttached`
        // (covering `debugger.attach` + `Page.enable` delays), AND prepend a synchronous
        // top-frame full-URL precondition inside `Runtime.evaluate` BEFORE reading ANY DOM
        // content so even a same-document SPA route change right before execution cannot
        // read the replacement route (`R49-P1-10`, `R50-P1-06`).
        await assertGuardedTarget(tabId)
        await this.ensureAttached(tabId)
        const cdpExpectedHref = await assertGuardedTarget(tabId)
        const guardedExpression = `(() => { if (window !== top || location.href !== ${JSON.stringify(cdpExpectedHref)}) { return { targetChanged: true }; } return (${expression}); })()`
        const cdp = await chrome.debugger.sendCommand({ tabId }, "Runtime.evaluate", {
          expression: guardedExpression,
          returnByValue: true,
          awaitPromise: true,
        })
        if ((cdp as any)?.result?.value?.targetChanged === true) {
          throw new Error("TARGET_CHANGED")
        }
        if ((cdp as any)?.exceptionDetails) {
          const text = String(
            (cdp as any).exceptionDetails?.exception?.description ||
              (cdp as any).exceptionDetails?.text ||
              "",
          )
          throw pageExceptionError("Runtime.evaluate raised a page exception", text)
        }
        report("cdp")
        return cdp
      }
      try {
        return await readPageText(this.getTabId(params), deps)
      } catch (e: any) {
        if (e?.message === "TARGET_CHANGED") {
          return { success: false, error: "target_changed" }
        }
        throw e
      }
    }
    return readPageText(this.getTabId(params), deps)
  }

  private async getPageHTML(params: Record<string, any>): Promise<ToolResult> {
    return readPageHtml(this.getTabId(params), params.selector ? String(params.selector) : undefined, this.pageReadDependencies())
  }

  private async getElementInfo(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    const loc = await this.resolveLocator(tabId, params, { requireLocator: true })
    if (loc.ok === false) return loc.result
    const selector = loc.selector
    if (!selector) {
      return codedToolError("ELEMENT_NOT_FOUND", "no element for get_element_info", {
        suggested_action: "refine_text_or_selector",
      })
    }
    const expression = `
      (() => {
        const el = document.querySelector(${JSON.stringify(selector)});
        if (!el) return null;
        const rect = el.getBoundingClientRect();
        return {
          x: rect.x, y: rect.y, width: rect.width, height: rect.height,
          visible: rect.width > 0 && rect.height > 0,
          text: el.textContent?.substring(0, 500) || '',
          tag: el.tagName?.toLowerCase(),
        };
      })()
    `
    try {
      const result = await this.safeEvaluate(tabId, expression)
      if (!result.result?.value) {
        return codedToolError("ELEMENT_NOT_FOUND", `Element not found: ${selector}`, {
          suggested_action: "refine_text_or_selector",
        })
      }
      return { success: true, data: result.result.value }
    } catch (e: any) {
      return await this.failInteractive(tabId, e, "ELEMENT_NOT_FOUND")
    }
  }

  // --- Page interaction tools ---

  private async applyResolvedClick(
    tabId: number,
    loc: { selector?: string; coords?: { x: number; y: number } },
    clickCount = 1,
  ): Promise<ToolResult> {
    const selector = loc.selector
    try {
      const coords = loc.coords || (selector ? await this.getElementCenter(tabId, selector) : null)
      if (!coords) {
        return codedToolError("ELEMENT_NOT_FOUND", "no click target", {
          suggested_action: "refine_text_or_selector",
        })
      }
      await this.mouseClickAt(tabId, coords, clickCount)
      return { success: true }
    } catch (err: any) {
      if (selector) {
        try {
          const found = await this.scriptingExecute(tabId,
            `(()=>{const el=document.querySelector(${JSON.stringify(selector)});if(el){el.focus();el.click();for(let i=1;i<${clickCount};i++)el.click();return true}return false})()`)
          if (found) return { success: true }
        } catch (e2: any) {
          return await this.failInteractive(tabId, e2)
        }
      }
      return await this.failInteractive(tabId, err, "ELEMENT_NOT_FOUND")
    }
  }

  private async click(params: Record<string, any>, clickCount = 1): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    const loc = await this.resolveLocator(tabId, params, { requireLocator: true })
    if (loc.ok === false) return loc.result
    return this.applyResolvedClick(tabId, loc, clickCount)
  }

  private async typeText(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    if (params.value === undefined || params.value === null) {
      return codedToolError("SELECTOR_OR_TEXT_REQUIRED", "value is required", {
        suggested_action: "provide_text_or_selector",
      })
    }

    const loc = await this.resolveLocator(tabId, params, { requireLocator: false })
    if (loc.ok === false) return loc.result

    if (loc.selector || loc.coords) {
      const clicked = await this.applyResolvedClick(tabId, loc, 1)
      if (!clicked.success) return clicked
      await new Promise((r) => setTimeout(r, 100))
    }

    try {
      await this.sendCdp(tabId, "Input.insertText", { text: String(params.value) })
      return { success: true }
    } catch (err: any) {
      try {
        const raw = await this.scriptingExecute(
          tabId,
          buildTypeFallbackExpression(String(params.value), loc.selector),
        )
        const fb = raw && typeof raw === "object" ? raw : { ok: !!raw, reason: "unsupported" }
        if (fb.ok) return { success: true }
        if (fb.reason === "unsupported") {
          return codedToolError("TYPE_UNSUPPORTED_EDITOR", "contenteditable/value fallback failed", {
            suggested_action: "click_then_type",
          })
        }
        return codedToolError("ELEMENT_NOT_FOUND", "no focused field to type into", {
          suggested_action: "click_then_type",
        })
      } catch (e2: any) {
        return await this.failInteractive(tabId, e2, "TYPE_UNSUPPORTED_EDITOR")
      }
    }
  }

  private async fillForm(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    if (!params.fields || !Array.isArray(params.fields)) {
      return codedToolError("SELECTOR_OR_TEXT_REQUIRED", "fields array is required", {
        suggested_action: "provide_text_or_selector",
      })
    }

    const filled: Array<{ selector?: string; text?: string }> = []
    for (const field of params.fields) {
      if (field.value === undefined || field.value === null) {
        return {
          ...codedToolError("SELECTOR_OR_TEXT_REQUIRED", "each field needs value", {
            suggested_action: "provide_text_or_selector",
          }),
          data: {
            ...codedToolError("SELECTOR_OR_TEXT_REQUIRED", "each field needs value").data,
            filled,
          },
        }
      }
      const loc = await this.resolveLocator(tabId, field, { requireLocator: true })
      if (loc.ok === false) {
        return { success: false, error: loc.result.error, data: { ...loc.result.data, filled } }
      }
      const clicked = await this.applyResolvedClick(tabId, loc, 1)
      if (!clicked.success) {
        return { success: false, error: clicked.error, data: { ...clicked.data, filled } }
      }
      if (field.clear_first !== false) {
        try {
          for (const payload of selectAllKeyPayloads()) {
            await this.sendCdp(tabId, "Input.dispatchKeyEvent", payload)
          }
          await this.sendCdp(tabId, "Input.dispatchKeyEvent", {
            type: "keyDown",
            key: "Delete",
            code: "Delete",
            windowsVirtualKeyCode: 46,
            nativeVirtualKeyCode: 46,
          })
          await this.sendCdp(tabId, "Input.dispatchKeyEvent", {
            type: "keyUp",
            key: "Delete",
            code: "Delete",
            windowsVirtualKeyCode: 46,
            nativeVirtualKeyCode: 46,
          })
        } catch (e: any) {
          const fail = await this.failInteractive(tabId, e)
          return { success: false, error: fail.error, data: { ...fail.data, filled } }
        }
      }
      try {
        await this.sendCdp(tabId, "Input.insertText", { text: String(field.value) })
      } catch (e: any) {
        const fb = await this.typeText({
          tabId,
          value: String(field.value),
          selector: loc.selector,
        })
        if (!fb.success) return { success: false, error: fb.error, data: { ...fb.data, filled } }
      }
      filled.push({ selector: field.selector, text: field.text })
    }
    return { success: true, data: { filled } }
  }

  /**
   * Scroll the page. X/Twitter and many SPAs do NOT scroll `window` — the feed
   * lives in an overflow:auto container.
   *
   * Priority (gt24cb regression): **CDP first**, chrome.scripting last.
   * fbf9452 put MAIN-world scripting first for SPA containers; on x.com that
   * path often fails with "Script injection failed in both ISOLATED and MAIN
   * worlds" even though CDP Runtime.evaluate / mouseWheel still work.
   */
  /**
   * Bind a mutating browser operation (`scroll`, `press_key`) to the live tab
   * navigation generation, URL, and `navigationKey` BEFORE any dispatch so mid-op
   * navigation invalidates all subsequent mutations (`R44-P0-01`, `R45-P0-01`).
   */
  private async createDocumentBinding(
    tabId: number,
    connection?: ToolConnection,
  ): Promise<
    | { ok: false; result: ToolResult }
    | {
        ok: true
        initialTabUrl?: string
        syncInvalidated: () => boolean
        isInvalidated: () => Promise<boolean>
        guardedConnection: ToolConnection
      }
  > {
    const connectionDead = () => Boolean(connection && !connection.current())
    const startNavGen = this.tabNavGen.get(tabId) ?? 0
    const startGlobalNavGen = this.globalNavGen
    const syncInvalidated = () =>
      connectionDead() ||
      this.globalNavGen !== startGlobalNavGen ||
      (this.tabNavGen.get(tabId) ?? 0) !== startNavGen
    const unavailable: ToolResult = {
      success: false,
      proven_not_dispatched: true,
      dispatched: false,
      error: "SITE_TARGET_UNAVAILABLE",
      error_code: "SITE_TARGET_UNAVAILABLE",
      data: { error_code: "SITE_TARGET_UNAVAILABLE" },
    }
    if (syncInvalidated()) {
      return { ok: false, result: unavailable }
    }
    let initialTabUrl: string | undefined
    if (typeof chrome.tabs?.get === "function") {
      try {
        const initialTab = await chrome.tabs.get(tabId)
        const idMismatch = connection?.native
          ? initialTab?.id !== tabId
          : initialTab?.id !== undefined && initialTab.id !== tabId
        if (!initialTab || idMismatch || initialTab.pendingUrl || initialTab.incognito) {
          return { ok: false, result: unavailable }
        }
        if (typeof connection?.navigationKey === "string") {
          const site = initialTab.url ? await browserSiteTarget(tabId, initialTab.url) : undefined
          if (site?.navigation_key !== connection.navigationKey) {
            return { ok: false, result: unavailable }
          }
        }
        initialTabUrl = initialTab.url
      } catch {
        if (connection?.native || typeof connection?.navigationKey === "string") {
          return { ok: false, result: unavailable }
        }
      }
    }
    const isInvalidated = async (): Promise<boolean> => {
      if (syncInvalidated()) return true
      if (typeof chrome.tabs?.get === "function") {
        try {
          const liveTab = await chrome.tabs.get(tabId)
          const idMismatch = connection?.native
            ? liveTab?.id !== tabId
            : liveTab?.id !== undefined && liveTab.id !== tabId
          if (!liveTab || idMismatch || liveTab.pendingUrl || liveTab.incognito) {
            return true
          }
          if (initialTabUrl !== undefined && liveTab.url !== initialTabUrl) {
            return true
          }
          if (typeof connection?.navigationKey === "string") {
            const site = liveTab.url ? await browserSiteTarget(tabId, liveTab.url) : undefined
            if (site?.navigation_key !== connection.navigationKey) return true
          }
        } catch {
          if (connection?.native || typeof connection?.navigationKey === "string" || initialTabUrl !== undefined) {
            return true
          }
        }
      }
      return syncInvalidated()
    }
    const guardedConnection: ToolConnection = {
      ...(connection ?? { current: () => true, native: false }),
      current: () => !syncInvalidated(),
    }
    if (await isInvalidated()) {
      return { ok: false, result: unavailable }
    }
    return { ok: true, initialTabUrl, syncInvalidated, isInvalidated, guardedConnection }
  }

  private async scroll(params: Record<string, any>, connection?: ToolConnection): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    const deltaX = Number(params.deltaX || 0) || 0
    const deltaY = Number(params.deltaY ?? params.amount ?? 500) || 500
    const x = Number(params.x || 400) || 400
    const y = Number(params.y || 400) || 400
    const unknownOutcome = (reason: string): ToolResult => ({
      success: false,
      dispatched: true,
      outcome_unknown: true,
      error: reason,
    })

    const binding = await this.createDocumentBinding(tabId, connection)
    if (!binding.ok) {
      return { success: false, proven_not_dispatched: true, error: "SITE_TARGET_UNAVAILABLE" }
    }
    const targetInvalidated = binding.isInvalidated
    const guardedConnection = binding.guardedConnection

    type ScrollReport = {
      mode: string
      moved: boolean | null
      before?: number
      after?: number
      deltaRequested: number
      tag?: string
      testid?: string | null
      scrollHeight?: number
      clientHeight?: number
      windowScrollY?: number
      path?: string
      warning?: string
    }

    const spaScrollExpr = buildSpaScrollExpression(deltaX, deltaY, x, y)
    // Strict closed allowlist of exact fields emitted by `spa-scroll-expr.ts` and the
    // scripting fallback. ANY foreign or contradictory key (`page_changed`, `effect_verified`,
    // `focused`, `hovered`, `dragged`, `locator_kind`, `exhausted`, `path`, `error`, etc.)
    // immediately fails closed as `outcome_unknown` with 0 subsequent writes (`R41-P0-01`).
    const ALLOWED_RAW_SCROLL_KEYS = new Set([
      "mode",
      "moved",
      "before",
      "after",
      "deltaRequested",
      "tag",
      "testid",
      "scrollHeight",
      "clientHeight",
      "windowScrollY",
    ])
    const isValidScrollReport = (v: unknown, expectedDeltaY: number): v is ScrollReport => {
      if (!v || typeof v !== "object" || Array.isArray(v)) return false
      const r = v as Record<string, unknown>
      for (const key of Object.keys(r)) {
        if (!ALLOWED_RAW_SCROLL_KEYS.has(key)) return false
      }
      // Raw DOM scroll reports MUST ONLY report `"window"` or `"element"` (`R40-P0-01`).
      if (r.mode !== "window" && r.mode !== "element") return false
      if (typeof r.moved !== "boolean") return false
      if (
        typeof r.deltaRequested !== "number" ||
        !Number.isFinite(r.deltaRequested) ||
        r.deltaRequested !== expectedDeltaY
      ) {
        return false
      }
      if (r.tag !== undefined && typeof r.tag !== "string") return false
      if (r.testid !== undefined && r.testid !== null && typeof r.testid !== "string") return false
      for (const numKey of ["scrollHeight", "clientHeight", "windowScrollY"] as const) {
        if (r[numKey] !== undefined && (typeof r[numKey] !== "number" || !Number.isFinite(r[numKey]))) {
          return false
        }
      }
      // Validate element dimensions independently BEFORE checking their relationship (`R43-P0-01`).
      if (typeof r.scrollHeight === "number" && r.scrollHeight < 0) return false
      if (typeof r.clientHeight === "number" && r.clientHeight < 0) return false
      if (typeof r.windowScrollY === "number" && r.windowScrollY < 0) return false
      // Require complete positional evidence from the extension's own raw DOM producers
      // (`spa-scroll-expr.ts` & `browser-bridge.ts` scripting fallback) before authorizing
      // any follow-up writes (`R38-P0-01`, `R39-P1-01`, `R45-P0-03`, `R46-P0-03`).
      if (
        typeof r.before !== "number" ||
        !Number.isFinite(r.before) ||
        typeof r.after !== "number" ||
        !Number.isFinite(r.after) ||
        r.before < 0 ||
        r.after < 0
      ) {
        return false
      }
      const diff = r.after - r.before
      const threshold = expectedDeltaY === 0 ? 1 : Math.min(2, Math.abs(expectedDeltaY))
      const deltaMoved = Math.abs(diff) >= threshold
      if (deltaMoved !== r.moved) return false
      if (r.moved && expectedDeltaY !== 0 && Math.sign(diff) !== Math.sign(expectedDeltaY)) {
        return false
      }
      if (r.mode === "window") {
        // Window-mode producer (`spa-scroll-expr.ts:88-91` & `browser-bridge.ts:2424-2431`)
        // emits the EXACT closed field set `{ mode, moved, before, after, deltaRequested, windowScrollY }`
        // with `windowScrollY === after` (`R42-P0-01`, `R46-P0-03`, `R47-P0-03`).
        if (
          r.tag !== undefined ||
          r.testid !== undefined ||
          r.scrollHeight !== undefined ||
          r.clientHeight !== undefined
        ) {
          return false
        }
        if (
          typeof r.windowScrollY !== "number" ||
          !Number.isFinite(r.windowScrollY) ||
          r.windowScrollY !== r.after
        ) {
          return false
        }
      } else {
        // Element-mode producer (`spa-scroll-expr.ts:69-75` & `browser-bridge.ts:2394-2405`)
        // ALWAYS emits `{ mode, moved, before, after, deltaRequested, tag, testid, scrollHeight,
        // clientHeight, windowScrollY }` with valid DOM `Element.tagName` and integer layout
        // dimensions (`scrollHeight`, `clientHeight`) — validate ALL fields unconditionally
        // before authorizing any follow-up input writes (`R45-P0-03`, `R46-P0-03`, `R47-P0-03`, `R48-P0-02`).
        if (
          typeof r.tag !== "string" ||
          !/^[A-Za-z][A-Za-z0-9:-]{0,31}$/.test(r.tag) ||
          !("testid" in r) ||
          (r.testid !== null && typeof r.testid !== "string") ||
          typeof r.scrollHeight !== "number" ||
          !Number.isSafeInteger(r.scrollHeight) ||
          r.scrollHeight < 0 ||
          typeof r.clientHeight !== "number" ||
          !Number.isSafeInteger(r.clientHeight) ||
          r.clientHeight < 0 ||
          typeof r.windowScrollY !== "number" ||
          !Number.isFinite(r.windowScrollY) ||
          r.windowScrollY < 0 ||
          r.scrollHeight < r.clientHeight
        ) {
          return false
        }
        // Reject physically impossible vertical positions beyond `scrollHeight - clientHeight`
        // (allowing 2px sub-pixel HiDPI rounding tolerance, `R45-P0-03`).
        const bound = r.scrollHeight - r.clientHeight + 2
        if (r.before > bound || r.after > bound) {
          return false
        }
      }
      return true
    }
    const isValidCdpInputAck = (v: unknown): boolean => this.isValidCdpInputAck(v)
    const isValidCdpEvalAck = (v: unknown): boolean => this.isValidCdpEvalAck(v)
    let data: ScrollReport | undefined
    let anyDispatched = false
    const errors: string[] = []
    let cdpAttached = false

    // Attach debugger BEFORE sending any potentially mutating CDP command so an
    // attach failure proves zero DOM/input mutation occurred (`R36-P0-03`).
    try {
      await this.ensureAttached(tabId)
      cdpAttached = true
    } catch (e: any) {
      errors.push(`cdp_attach: ${e?.message || e}`)
    }
    if (await targetInvalidated()) {
      return { success: false, proven_not_dispatched: true, error: "SITE_TARGET_UNAVAILABLE" }
    }

    // 1) CDP Runtime.evaluate — primary for CSP-restricted SPAs (x.com)
    if (cdpAttached) {
      if (await targetInvalidated()) {
        return { success: false, proven_not_dispatched: true, error: "SITE_TARGET_UNAVAILABLE" }
      }
      let sent: { dispatched: false } | { dispatched: true; result: any }
      try {
        sent = await this.sendCdpIfConnected(
          tabId,
          "Runtime.evaluate",
          {
            expression: spaScrollExpr,
            returnByValue: true,
          },
          guardedConnection,
        )
      } catch (e: any) {
        // Response lost or CDP errored AFTER dispatching mutating JS — MUST stop
        // immediately with OutcomeUnknown (no wheel/key/scripting replay, `R36-P0-03`).
        return unknownOutcome(`SCROLL_OUTCOME_UNKNOWN: cdp_runtime: ${e?.message || e}`)
      }
      if (!sent.dispatched) {
        return { success: false, proven_not_dispatched: true, error: "SITE_TARGET_UNAVAILABLE" }
      }
      anyDispatched = true
      const cdp = sent.result
      if (await targetInvalidated()) {
        return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_after_cdp_runtime")
      }
      if (!isValidCdpEvalAck(cdp)) {
        // Reject top-level error/exceptionDetails or non-object CDP envelopes (`R38-P0-01`, `R40-P0-02`).
        return unknownOutcome(
          `SCROLL_OUTCOME_UNKNOWN: ${
            cdp?.exceptionDetails?.exception?.description ||
            cdp?.exceptionDetails?.text ||
            (typeof cdp?.error === "string" ? cdp.error : cdp?.error?.message) ||
            "Runtime.evaluate error envelope"
          }`,
        )
      }
      if (isValidScrollReport(cdp?.result?.value, deltaY)) {
        data = { ...cdp.result.value, path: "cdp_runtime" }
      } else {
        // Missing, malformed, or self-contradictory scroll report after dispatching mutating JS (`R37-P0-01`, `R38-P0-01`).
        return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: malformed_cdp_runtime_receipt")
      }
    }

    // 2) CDP mouseWheel — OS-level wheel into the page (ONLY when Step 1 completed
    //    cleanly with a validated `moved === false` receipt and document binding is still valid, `R36-P0-03`, `R37-P0-01`, `R44-P0-01`).
    if (cdpAttached && data?.moved === false) {
      if (await targetInvalidated()) {
        return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_before_wheel")
      }
      let wheelSent: { dispatched: false } | { dispatched: true; result: any }
      try {
        wheelSent = await this.sendCdpIfConnected(
          tabId,
          "Input.dispatchMouseEvent",
          {
            type: "mouseWheel",
            x,
            y,
            deltaX,
            deltaY,
          },
          guardedConnection,
        )
      } catch (e: any) {
        return unknownOutcome(`SCROLL_OUTCOME_UNKNOWN: cdp_mouse_wheel: ${e?.message || e}`)
      }
      if (!wheelSent.dispatched) {
        return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_before_wheel")
      }
      anyDispatched = true
      if (await targetInvalidated()) {
        return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_after_wheel")
      }
      if (!isValidCdpInputAck(wheelSent.result)) {
        return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: missing_cdp_wheel_receipt")
      }
      data = {
        ...data,
        path: `${data.path}+cdp_mouse_wheel`,
        warning:
          (data.warning ? data.warning + " " : "") +
          "Also dispatched CDP mouseWheel; re-check get_page_text.",
      }
    }

    // 3) CDP PageDown/PageUp as third signal (X timeline often listens to keyboard).
    // S42 P1: direction must match deltaY — never force PageDown on scroll-up.
    // Skip when deltaY === 0 (horizontal-only scroll).
    if (cdpAttached && data?.moved === false && deltaY !== 0) {
      if (await targetInvalidated()) {
        return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_before_keyDown")
      }
      const pageKey = deltaY > 0 ? "PageDown" : "PageUp"
      const vk = deltaY > 0 ? 34 : 33
      try {
        const downSent = await this.sendCdpIfConnected(
          tabId,
          "Input.dispatchKeyEvent",
          {
            type: "keyDown",
            key: pageKey,
            code: pageKey,
            windowsVirtualKeyCode: vk,
            nativeVirtualKeyCode: vk,
          },
          guardedConnection,
        )
        if (!downSent.dispatched) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_before_keyDown")
        }
        anyDispatched = true
        if (await targetInvalidated()) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_after_keyDown")
        }
        if (!isValidCdpInputAck(downSent.result)) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: missing_cdp_keyDown_receipt")
        }
        const upSent = await this.sendCdpIfConnected(
          tabId,
          "Input.dispatchKeyEvent",
          {
            type: "keyUp",
            key: pageKey,
            code: pageKey,
            windowsVirtualKeyCode: vk,
            nativeVirtualKeyCode: vk,
          },
          guardedConnection,
        )
        if (!upSent.dispatched) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_before_keyUp")
        }
        if (await targetInvalidated()) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_after_keyUp")
        }
        if (!isValidCdpInputAck(upSent.result)) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: missing_cdp_keyUp_receipt")
        }
      } catch (e: any) {
        // keyDown or keyUp failed/dropped — NEVER fall through to scripting or
        // report earlier success (`R36-P0-03`).
        return unknownOutcome(`SCROLL_OUTCOME_UNKNOWN: cdp_page_key: ${e?.message || e}`)
      }
      const pathTag = deltaY > 0 ? "cdp_pagedown" : "cdp_pageup"
      data = {
        ...data,
        path: data.path ? `${data.path}+${pathTag}` : pathTag,
        warning:
          (data.warning ? data.warning + " " : "") +
          `Also sent ${pageKey}; verify with get_page_text.`,
      }
    }

    // 4) chrome.scripting MAIN — ONLY reachable when either debugger attach failed
    //    before any CDP dispatch OR prior CDP steps all returned validated clean receipts
    //    AND the bound document has NOT navigated (`R36-P0-03`, `R37-P0-01`, `R44-P0-01`).
    //    Atomically binds injection to the pre-observed `documentId` and verifies
    //    `window === top && location.href === expectedUrl` inside the injected callback
    //    before performing ANY DOM scroll (`R45-P0-02`).
    if (data?.moved !== true) {
      if (await targetInvalidated()) {
        return anyDispatched
          ? unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_before_scripting")
          : { success: false, proven_not_dispatched: true, error: "SITE_TARGET_UNAVAILABLE" }
      }
      try {
        const probeFrames = await chrome.scripting.executeScript({
          target: { tabId, frameIds: [0] },
          world: "ISOLATED",
          func: () => location.href,
        })
        const probeRow =
          Array.isArray(probeFrames) && probeFrames.length === 1
            ? (probeFrames[0] as { frameId?: unknown; documentId?: unknown; result?: unknown; error?: unknown } | undefined)
            : undefined
        const probeValid =
          Boolean(probeRow) &&
          typeof probeRow === "object" &&
          !Array.isArray(probeRow) &&
          probeRow!.error === undefined &&
          probeRow!.frameId === 0 &&
          typeof probeRow!.documentId === "string" &&
          probeRow!.documentId.length > 0 &&
          typeof probeRow!.result === "string" &&
          probeRow!.result.length > 0 &&
          (binding.initialTabUrl === undefined || probeRow!.result === binding.initialTabUrl)
        const probeNavValid =
          !probeValid
            ? false
            : typeof connection?.navigationKey === "string"
              ? (await browserSiteTarget(tabId, probeRow!.result as string))?.navigation_key ===
                connection.navigationKey
              : true
        if (!probeValid || !probeNavValid || (await targetInvalidated())) {
          return anyDispatched
            ? unknownOutcome("SCROLL_OUTCOME_UNKNOWN: scripting_document_binding_failed")
            : { success: false, proven_not_dispatched: true, error: "SITE_TARGET_UNAVAILABLE" }
        }
        const boundDocumentId = probeRow!.documentId as string
        const expectedHref = probeRow!.result as string
        anyDispatched = true
        const injected = await chrome.scripting.executeScript({
          target: { tabId, documentIds: [boundDocumentId] },
          world: "MAIN",
          func: (dx: number, dy: number, wheelX: number, wheelY: number, expectedUrl: string) => {
            if (window !== top || location.href !== expectedUrl) return null
            const isScrollable = (el: Element): el is HTMLElement => {
              if (!(el instanceof HTMLElement)) return false
              const st = getComputedStyle(el)
              const oy = st.overflowY
              if (oy !== "auto" && oy !== "scroll" && oy !== "overlay") return false
              return el.scrollHeight > el.clientHeight + 40 && el.clientHeight > 80
            }
            const prefs = [
              '[data-testid="primaryColumn"]',
              'main[role="main"]',
              '[role="main"]',
              '[data-testid="cellInnerDiv"]',
              "div[aria-label*='Timeline']",
              "section[role='region']",
            ]
            let target: HTMLElement | null = null
            for (const sel of prefs) {
              const el = document.querySelector(sel)
              if (el && isScrollable(el)) {
                target = el
                break
              }
              if (el) {
                const nested = Array.from(el.querySelectorAll("*")).find(isScrollable)
                if (nested) {
                  target = nested as HTMLElement
                  break
                }
              }
            }
            if (!target) {
              let bestRoom = 0
              for (const el of Array.from(document.querySelectorAll("body *"))) {
                if (!isScrollable(el)) continue
                const room = el.scrollHeight - el.clientHeight
                if (room > bestRoom) {
                  bestRoom = room
                  target = el
                }
              }
            }
            const threshold = dy === 0 ? 1 : Math.min(2, Math.abs(dy))
            const winBefore = window.scrollY || document.documentElement.scrollTop || 0
            if (target) {
              const before = target.scrollTop
              target.scrollBy({ left: dx, top: dy, behavior: "auto" })
              if (Math.abs(target.scrollTop - before) < threshold && dy !== 0) target.scrollTop = before + dy
              let after = target.scrollTop
              if (Math.abs(after - before) < threshold) {
                try {
                  const r = target.getBoundingClientRect()
                  target.dispatchEvent(
                    new WheelEvent("wheel", {
                      bubbles: true,
                      cancelable: true,
                      deltaX: dx,
                      deltaY: dy,
                      clientX: r.left + Math.min(r.width / 2, 200),
                      clientY: r.top + Math.min(r.height / 2, 200),
                    }),
                  )
                } catch { /* ignore */ }
                after = target.scrollTop
              }
              return {
                mode: "element",
                moved: Math.abs(after - before) >= threshold,
                before,
                after,
                deltaRequested: dy,
                tag: target.tagName,
                testid: target.getAttribute("data-testid"),
                scrollHeight: target.scrollHeight,
                clientHeight: target.clientHeight,
                windowScrollY: winBefore,
              }
            }
            window.scrollBy(dx, dy)
            let winAfter = window.scrollY || document.documentElement.scrollTop || 0
            if (Math.abs(winAfter - winBefore) < threshold) {
              try {
                document.dispatchEvent(
                  new WheelEvent("wheel", {
                    bubbles: true,
                    cancelable: true,
                    deltaX: dx,
                    deltaY: dy,
                    clientX: wheelX,
                    clientY: wheelY,
                  }),
                )
              } catch { /* ignore */ }
              winAfter = window.scrollY || document.documentElement.scrollTop || 0
            }
            return {
              mode: "window",
              moved: Math.abs(winAfter - winBefore) >= threshold,
              before: winBefore,
              after: winAfter,
              deltaRequested: dy,
              windowScrollY: winAfter,
            }
          },
          args: [deltaX, deltaY, x, y, expectedHref],
        })
        if (await targetInvalidated()) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_after_scripting")
        }
        // Require a single matching main-frame execution result bound to the exact
        // pre-observed `documentId` matching `native-browser-guard.ts:468-470` (`R44-P0-04`, `R45-P0-02`).
        if (!Array.isArray(injected) || injected.length !== 1) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: scripting_invalid_result_count")
        }
        const firstInjected = injected[0] as
          | { frameId?: unknown; documentId?: unknown; result?: unknown; error?: unknown }
          | undefined
        const invalidEnvelope =
          !firstInjected ||
          typeof firstInjected !== "object" ||
          Array.isArray(firstInjected) ||
          firstInjected.error !== undefined ||
          Object.keys(firstInjected).some(
            (k) => k !== "frameId" && k !== "documentId" && k !== "result",
          ) ||
          ("frameId" in firstInjected && firstInjected.frameId !== 0) ||
          (connection?.native === true && firstInjected.frameId !== 0) ||
          ("documentId" in firstInjected && firstInjected.documentId !== boundDocumentId) ||
          (connection?.native === true && firstInjected.documentId !== boundDocumentId)
        if (invalidEnvelope) {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: scripting_error_envelope")
        }
        const scriptData = firstInjected.result
        if (isValidScrollReport(scriptData, deltaY)) {
          data = { ...scriptData, path: data?.path ? `${data.path}+scripting` : "scripting" }
        } else {
          return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: malformed_scripting_receipt")
        }
      } catch (e: any) {
        if (anyDispatched) {
          return unknownOutcome(`SCROLL_OUTCOME_UNKNOWN: scripting: ${e?.message || e}`)
        }
        errors.push(`scripting: ${e?.message || e}`)
      }
    }

    if (await targetInvalidated()) {
      return anyDispatched
        ? unknownOutcome("SCROLL_OUTCOME_UNKNOWN: target_invalidated_before_return")
        : { success: false, proven_not_dispatched: true, dispatched: false, error: "SITE_TARGET_UNAVAILABLE" }
    }
    if (data) {
      if (data.moved === false) {
        return {
          success: true,
          dispatched: true,
          data: {
            ...data,
            warning:
              data.warning ||
              "Scroll did not change scrollTop (common on X/Twitter SPA if feed scroller not found). " +
                "Try press_key PageDown, or re-check get_page_text. " +
                "Do NOT claim the page scrolled without verifying content changed.",
          },
        }
      }
      return { success: true, dispatched: true, data }
    }

    // If neither CDP nor MAIN scripting ever dispatched a mutating command (e.g.,
    // debugger attach failed AND the read-only ISOLATED probe threw), report
    // `proven_not_dispatched: true` instead of false `outcome_unknown: true` (`R46-P1-12`).
    if (!anyDispatched) {
      return {
        success: false,
        proven_not_dispatched: true,
        dispatched: false,
        error: `SCROLL_NOT_DISPATCHED: ${errors.join("; ") || "not_dispatched"}`,
      }
    }

    return {
      success: false,
      dispatched: true,
      outcome_unknown: true,
      error: `SCROLL_EXHAUSTED: ${errors.join("; ") || "unknown"}`,
      data: {
        mode: "exhausted",
        moved: false,
        deltaRequested: deltaY,
        path: "none",
      },
    }
  }

  private async pressKey(params: Record<string, any>, connection?: ToolConnection): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    if (!params.key) {
      return {
        ...codedToolError("SELECTOR_OR_TEXT_REQUIRED", "key is required", {
          suggested_action: "provide_text_or_selector",
        }),
        proven_not_dispatched: true,
      }
    }
    const unknownOutcome = (error: string): ToolResult => ({
      success: false,
      dispatched: true,
      outcome_unknown: true,
      error,
    })
    const binding = await this.createDocumentBinding(tabId, connection)
    if (binding.ok === false) {
      return binding.result
    }
    const fromMask =
      typeof params.modifiers === "number" ? keysFromLegacyModifierMask(params.modifiers) : undefined
    const keys = {
      altKey: params.altKey === true || fromMask?.altKey || false,
      ctrlKey: params.ctrlKey === true || fromMask?.ctrlKey || false,
      metaKey: params.metaKey === true || fromMask?.metaKey || false,
      shiftKey: params.shiftKey === true || fromMask?.shiftKey || false,
    }
    const modifiers = cdpModifiersFromKeys(keys)
    const vk = windowsVirtualKeyCode(String(params.key))
    const payload: Record<string, unknown> = {
      key: params.key,
      code: params.code || `Key${String(params.key).toUpperCase()}`,
      ...keys,
      modifiers,
      ...(vk !== undefined ? { windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk } : {}),
    }
    // Attach BEFORE any key dispatch and re-verify document generation + live target
    // so navigation during debugger attach NEVER dispatches keyDown/keyUp (`R39-P0-02`, `R45-P0-01`).
    try {
      await this.ensureAttached(tabId)
    } catch (e: any) {
      // Return a bounded pre-dispatch refusal envelope compatible with Rust's
      // raw receipt classifier (no `tab_url` / `suggested_action` metadata, `R40-P1-04`).
      const attach = classifyAttachFailure(await this.getTabUrl(tabId))
      const code = attach.error_code || "CDP_ATTACH_FAILED"
      return {
        success: false,
        proven_not_dispatched: true,
        dispatched: false,
        error: code,
        error_code: code,
        data: { error_code: code },
      }
    }
    if (await binding.isInvalidated()) {
      return {
        success: false,
        proven_not_dispatched: true,
        dispatched: false,
        error: "SITE_TARGET_UNAVAILABLE",
        error_code: "SITE_TARGET_UNAVAILABLE",
        data: { error_code: "SITE_TARGET_UNAVAILABLE" },
      }
    }
    let downSent: { dispatched: false } | { dispatched: true; result: any }
    try {
      downSent = await this.sendCdpIfConnected(
        tabId,
        "Input.dispatchKeyEvent",
        { type: "keyDown", ...payload },
        binding.guardedConnection,
      )
    } catch (e: any) {
      return unknownOutcome(`PRESS_KEY_OUTCOME_UNKNOWN: keyDown: ${e?.message || e}`)
    }
    if (!downSent.dispatched) {
      return {
        success: false,
        proven_not_dispatched: true,
        dispatched: false,
        error: "SITE_TARGET_UNAVAILABLE",
        error_code: "SITE_TARGET_UNAVAILABLE",
        data: { error_code: "SITE_TARGET_UNAVAILABLE" },
      }
    }
    if ((await binding.isInvalidated()) || !this.isValidCdpInputAck(downSent.result)) {
      return unknownOutcome("PRESS_KEY_OUTCOME_UNKNOWN: target_invalidated_or_bad_keyDown")
    }
    let upSent: { dispatched: false } | { dispatched: true; result: any }
    try {
      upSent = await this.sendCdpIfConnected(
        tabId,
        "Input.dispatchKeyEvent",
        { type: "keyUp", ...payload },
        binding.guardedConnection,
      )
    } catch (e: any) {
      return unknownOutcome(`PRESS_KEY_OUTCOME_UNKNOWN: keyUp: ${e?.message || e}`)
    }
    if (!upSent.dispatched || (await binding.isInvalidated()) || !this.isValidCdpInputAck(upSent.result)) {
      return unknownOutcome("PRESS_KEY_OUTCOME_UNKNOWN: target_invalidated_or_bad_keyUp")
    }
    if (
      connection?.native &&
      typeof connection.supportsV2 === "function" &&
      !connection.supportsV2("receipt_v2")
    ) {
      return { success: true }
    }
    return {
      success: true,
      dispatched: true,
      data: { dispatched: "press_key", key_sent: String(params.key), effect_verified: false },
    }
  }

  private async hover(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    const loc = await this.resolveLocator(tabId, params, { requireLocator: true })
    if (loc.ok === false) return loc.result
    const selector = loc.selector
    try {
      const coords = loc.coords || (selector ? await this.getElementCenter(tabId, selector) : null)
      if (!coords) {
        return codedToolError("ELEMENT_NOT_FOUND", "no hover target", {
          suggested_action: "refine_text_or_selector",
        })
      }
      await this.sendCdp(tabId, "Input.dispatchMouseEvent", { type: "mouseMoved", x: coords.x, y: coords.y })
      return { success: true }
    } catch (err: any) {
      if (selector) {
        try {
          const found = await this.scriptingExecute(tabId,
            `(()=>{const el=document.querySelector(${JSON.stringify(selector)});if(el){el.dispatchEvent(new MouseEvent('mouseenter',{bubbles:true}));el.dispatchEvent(new MouseEvent('mouseover',{bubbles:true}));return true}return false})()`)
          if (found) return { success: true }
        } catch (e2: any) {
          return await this.failInteractive(tabId, e2)
        }
      }
      return await this.failInteractive(tabId, err, "ELEMENT_NOT_FOUND")
    }
  }

  private async selectOption(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    if (params.value === undefined) {
      return codedToolError("SELECTOR_OR_TEXT_REQUIRED", "value is required", {
        suggested_action: "provide_text_or_selector",
      })
    }
    const loc = await this.resolveLocator(tabId, params, { requireLocator: true })
    if (loc.ok === false) return loc.result
    const selector = loc.selector
    if (!selector) {
      return codedToolError("ELEMENT_NOT_FOUND", "select element not found", {
        suggested_action: "refine_text_or_selector",
      })
    }
    try {
      const raw = await this.safeEvaluate(tabId, `
        (() => {
          const el = document.querySelector(${JSON.stringify(selector)});
          if (!el) return {ok:false};
          el.value = ${JSON.stringify(String(params.value))};
          el.dispatchEvent(new Event('change', { bubbles: true }));
          return {ok:true};
        })()
      `)
      if (!raw?.result?.value?.ok) {
        return codedToolError("ELEMENT_NOT_FOUND", "Select not found", {
          suggested_action: "refine_text_or_selector",
        })
      }
      return { success: true }
    } catch (e: any) {
      return await this.failInteractive(tabId, e, "ELEMENT_NOT_FOUND")
    }
  }

  private async dragAndDrop(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    const fromLoc = await this.resolveLocator(
      tabId,
      { selector: params.from_selector, text: params.from_text, exact: params.exact },
      { requireLocator: true },
    )
    if (fromLoc.ok === false) return fromLoc.result
    const toLoc = await this.resolveLocator(
      tabId,
      { selector: params.to_selector, text: params.to_text, exact: params.exact },
      { requireLocator: true },
    )
    if (toLoc.ok === false) return toLoc.result
    try {
      const from =
        fromLoc.coords ||
        (fromLoc.selector ? await this.getElementCenter(tabId, fromLoc.selector) : null)
      const to =
        toLoc.coords ||
        (toLoc.selector ? await this.getElementCenter(tabId, toLoc.selector) : null)
      if (!from || !to) {
        return codedToolError("ELEMENT_NOT_FOUND", "drag_and_drop needs from and to targets", {
          suggested_action: "refine_text_or_selector",
        })
      }

      await this.sendCdp(tabId, "Input.dispatchMouseEvent", { type: "mousePressed", x: from.x, y: from.y, button: "left", buttons: 1, clickCount: 1 })
      const steps = 10
      for (let i = 1; i <= steps; i++) {
        const x = from.x + (to.x - from.x) * (i / steps)
        const y = from.y + (to.y - from.y) * (i / steps)
        await this.sendCdp(tabId, "Input.dispatchMouseEvent", { type: "mouseMoved", x, y, button: "left", buttons: 1 })
        await new Promise(r => setTimeout(r, 30))
      }
      await this.sendCdp(tabId, "Input.dispatchMouseEvent", { type: "mouseReleased", x: to.x, y: to.y, button: "left", buttons: 0, clickCount: 1 })
      return { success: true }
    } catch (e: any) {
      return await this.failInteractive(tabId, e, "ELEMENT_NOT_FOUND")
    }
  }

  // --- Advanced tools ---

  private async waitFor(params: Record<string, any>, connection?: ToolConnection): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    const mode = resolveWaitForMode(params)
    if (mode.kind === "invalid") {
      return codedToolError("WAIT_CONDITION_REQUIRED", mode.error, {
        suggested_action: "wait_for_network_idle",
      })
    }

    if (mode.kind === "selector") {
      const timeout = typeof params.timeout === "number" && params.timeout > 0 ? params.timeout : 15000
      const interval = params.interval || 500
      const start = Date.now()
      // Keep waiting for the WHOLE deadline (same as before this fix): a slow
      // navigation must not abort the wait. What changes is only the verdict at
      // the end — see the split below. (dual-review pi: a round-count budget
      // collapsed the tolerance window from the full deadline to ~2×interval.)
      let probeError: unknown = null
      let anyProbeSucceeded = false
      let channel: "cdp" | "scripting" = "cdp"
      while (Date.now() - start < timeout) {
        try {
          if (connection && !connection.current()) return {success:false,error:"SITE_TARGET_UNAVAILABLE"}
          const probe = connection?.native ? await this.isolatedProbe(tabId,mode.selector) : await this.probeSelectorExists(tabId, mode.selector)
          channel = probe.channel
          anyProbeSucceeded = true
          probeError = null
          if (probe.exists === mode.expectVisible) {
            return { success: true, data: { elapsed_ms: Date.now() - start, probe_channel: probe.channel } }
          }
        } catch (e) {
          // Both probe channels failed: infrastructure, not "the element is
          // absent". Remember the reason and keep waiting.
          probeError = e
        }
        await new Promise(r => setTimeout(r, interval))
      }
      // Exactly one discriminator: did ANY reading ever come back? A wait whose
      // probe never once succeeded is not a slow page — it is a broken probe, and
      // saying "timed out" would repeat the misattribution this ticket is about.
      if (!anyProbeSucceeded && probeError) {
        if (connection?.native) return codedToolError("WAIT_PROBE_FAILED", "Cannot inspect this page.", {suggested_action:"list_tabs"})
        // Not one single reading ever came back, so this is NOT a timeout on a
        // working probe: surface the real transport reason instead of pretending
        // the element is missing (#554; dual-review claude/pi/kimi all landed here).
        // `probeError.pageText` is forwarded to the data channel by failInteractive
        // itself — one mechanism for every caller (#556).
        return await this.failInteractive(tabId, probeError, "WAIT_PROBE_FAILED")
      }
      // Genuine timeout: at least one probe succeeded, the condition just never
      // held. The message keeps the word "timeout" so classifyError still scores
      // it recoverable (same as before this fix) rather than a fatal halt.
      return codedToolError(
        "WAIT_TIMEOUT",
        `timeout after ${timeout}ms waiting for selector ${JSON.stringify(mode.selector)} to be ${mode.expectVisible ? "visible" : "hidden"}`,
        { suggested_action: "get_page_text", probe_channel: channel, elapsed_ms: Date.now() - start },
      )
    }

    await this.waitForTabLoad(tabId, mode.timeoutMs)
    await new Promise(r => setTimeout(r, mode.settleMs))
    return { success: true, data: { mode: "network_idle", settle_ms: mode.settleMs } }
  }

  private async isolatedProbe(tabId: number, selector: string) {
    const rows = await chrome.scripting.executeScript({
      target:{tabId,frameIds:[0]},world:"ISOLATED",func:(s:string)=>!!document.querySelector(s),args:[selector]
    })
    if (rows.length!==1 || rows[0].frameId!==0 || !rows[0].documentId ||
        typeof rows[0].result!=="boolean") throw new Error("WAIT_PROBE_FAILED")
    return { channel:"scripting" as const, exists:rows[0].result }
  }

  private async evaluate(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    if (!params.code) throw new Error("code is required")

    // P1-3: approved evaluate must execute the code bound by security_token /
    // shown at L2 — never post-approval sanitizeText rewrite (Option A).
    // Companion issues token on original code; unapproved path never bare-runs.
    const decision = resolveEvaluateExecution(params)
    // Use `=== false` so TS narrows EvaluateExecutionDecision union.
    if (decision.allowed === false) {
      // Returned refusals do not pass through executeInner's thrown-prefix
      // translation; carry the host code to the classifier explicitly.
      return { success: false, error: decision.error, data: { error_code: "EVALUATE_AUTH_REQUIRED" } }
    }

    // ADVISORY ONLY (audit H9): detectDangerousApis annotates the result with
    // statically-matchable risky tokens. It does NOT gate execution — the
    // companion-side SecurityConfirmationManager is the sole authority for
    // whether `evaluate` runs (design decision A4②). The field is named
    // `risk_pattern_matches` (not `has_dangerous_apis`) so an empty result is
    // not mistaken for a safety verdict: regex cannot resolve runtime dispatch
    // like window["ev"+"al"](...), so absence of matches ≠ safe.
    const matches = decision.risk_pattern_matches
    const codeToExecute = decision.code

    let result: any
    try {
      result = await this.sendCdp(tabId, "Runtime.evaluate", {
        expression: codeToExecute,
        returnByValue: true,
        awaitPromise: params.await_promise !== false,
      })
    } catch (cdpErr: any) {
      try {
        const scripted = await this.scriptingExecute(tabId, codeToExecute)
        result = { result: {
          value: scripted,
          type: scripted === undefined ? "undefined" : typeof scripted,
          ...(scripted === null ? { subtype: "null" } : {}),
        } }
      } catch (scriptErr: any) {
        return await this.failInteractive(
          tabId,
          new Error(`${cdpErr?.message || cdpErr}; scripting fallback: ${scriptErr?.message || scriptErr}`),
        )
      }
    }

    if (result?.exceptionDetails) {
      // #558: same family as #556 — the page decides this text, so it must not
      // enter `message` (classifyError reads it). Own wording + data channel.
      const pageText = untrustedPageText(
        result.exceptionDetails?.exception?.description || result.exceptionDetails?.text,
      )
      return codedToolError(
        "EVAL_THROWN",
        "the evaluated expression threw a page exception",
        {
          suggested_action: "fix_expression",
          ...(pageText ? { page_text_untrusted: pageText } : {}),
        },
      )
    }

    const remote = result?.result
    const value = remote?.value
    const type = remote?.type
    const typed = remote !== null && typeof remote === "object" && !Array.isArray(remote) && Object.hasOwn(remote, "type")
    // Only the host protocol/scripting result supplies these fields. A live
    // probe alone cannot prove that a missing/malformed original response ran.
    const nullCompletion = typed && type === "object" && remote.subtype === "null" &&
      Object.hasOwn(remote, "value") && value === null && remote.objectId === undefined && remote.unserializableValue === undefined
    const undefinedCompletion = typed && type === "undefined" && value === undefined &&
      remote.subtype === undefined && remote.objectId === undefined && remote.unserializableValue === undefined

    if (nullCompletion || (value !== null && value !== undefined && type !== "undefined")) {
      return {
        success: true,
        data: {
          result: value,
          type,
          ...(nullCompletion ? { evaluate_kind: "null_completion" } : {}),
          risk_pattern_matches: matches.length > 0 ? matches : undefined,
        },
      }
    }

    if (!undefinedCompletion) {
      return codedToolError("EVALUATE_NULL_RESULT", "evaluate did not return a valid typed completion", {
        suggested_action: "fix_expression",
      })
    }

    let probeOk = false
    try {
      const probe = await this.sendCdp(tabId, "Runtime.evaluate", {
        expression: "1+1===2",
        returnByValue: true,
      })
      probeOk = !probe?.exceptionDetails && probe?.result?.type === "boolean" &&
        Object.hasOwn(probe.result, "value") && probe.result.value === true
    } catch {
      try {
        probeOk = (await this.scriptingExecute(tabId, "1+1===2")) === true
      } catch (e: any) {
        return await this.failInteractive(tabId, e)
      }
    }

    if (probeOk) {
      return {
        success: true,
        data: {
          result: value,
          type,
          evaluate_kind: "empty_completion",
          risk_pattern_matches: matches.length > 0 ? matches : undefined,
        },
      }
    }

    return codedToolError("EVAL_DEAD_WORLD", "page JS world did not return a live completion (probe 1+1===2 failed)", {
      suggested_action: "list_tabs",
    })
  }

  private async uploadFile(params: Record<string, any>): Promise<ToolResult> {
    const tabId = this.getTabId(params)
    if (!params.selector || !params.filePath) throw new Error("selector and filePath are required")
    await this.ensureAttached(tabId)
    try {
      const { root } = await this.sendCdp(tabId, "DOM.getDocument", {})
      if (!root?.nodeId) throw new Error("Could not retrieve DOM Document root")

      const { nodeId } = await this.sendCdp(tabId, "DOM.querySelector", {
        nodeId: root.nodeId,
        selector: params.selector,
      })

      if (!nodeId) throw new Error(`Element not found for selector: ${params.selector}`)

      await chrome.debugger.sendCommand({ tabId }, "DOM.setFileInputFiles", {
        files: [params.filePath],
        nodeId: nodeId,
      })
      return { success: true }
    } catch (e: any) {
      throw new Error(`Upload failed: ${e.message}`)
    }
  }

  private async browserDownload(params: Record<string, any>): Promise<ToolResult> {
    return runBrowserDownload(this as any, params)
  }

  /** #au4dch DL-1: read-only search of completed chrome.downloads items. */
  private async downloadsFind(params: Record<string, any>): Promise<ToolResult> {
    try {
      return await runDownloadsFind(params)
    } catch (e: any) {
      const msg = e?.message || String(e)
      return {
        success: false,
        error: msg,
        data: {
          error_code: /importScripts|failed to load/i.test(msg)
            ? "DOWNLOADS_FIND_CHUNK_LOAD"
            : "DOWNLOADS_FIND_FAILED",
          user_hint_zh:
            "本地下载列表读取失败。请到 chrome://extensions 重载 CMspark 扩展后重试；" +
            "若刚更新扩展请完全关闭再打开 Side Panel。也可让我改用 browser_download 指定按钮文字/选择器下载。",
          suggested_action: "reload_extension_or_browser_download",
        },
      }
    }
  }

  /** @deprecated D18 — use browser_download */
  private async download(params: Record<string, any>): Promise<ToolResult> {
    return this.browserDownload(params)
  }

  // --- Geom helpers ---

  private async waitForSelector(tabId: number, selector: string, timeoutMs: number): Promise<void> {
    const expression = `!!document.querySelector(${selectorJsLiteral(selector)})`
    const start = Date.now()
    while (Date.now() - start < timeoutMs) {
      try {
        const result = await this.sendCdp(tabId, "Runtime.evaluate", { expression, returnByValue: true })
        if (result.result?.value) return
      } catch {
        const value = await this.scriptingExecute(tabId, expression)
        if (value) return
      }
      await new Promise(r => setTimeout(r, 200))
    }
    // Timeout is not fatal — getElementCenter will give the canonical "not found" error
  }

  private async getElementCenter(tabId: number, selector?: string, scrollIntoView = true): Promise<{ x: number; y: number }> {
    if (!selector) {
      throw new Error("SELECTOR_REQUIRED: interactive tools need a CSS selector (no default 300,300 click)")
    }
    const scrollExpr = scrollIntoView
      ? `if(r.bottom<0||r.top>window.innerHeight||r.right<0||r.left>window.innerWidth){el.scrollIntoView({block:'center',inline:'center',behavior:'instant'});r=el.getBoundingClientRect();}`
      : ""
    const expression = `(()=>{const el=document.querySelector(${selectorJsLiteral(selector)});if(!el)return null;let r=el.getBoundingClientRect();${scrollExpr}return{x:r.x+r.width/2,y:r.y+r.height/2}})()`

    // Try CDP first
    try {
      const result = await this.sendCdp(tabId, "Runtime.evaluate", { expression, returnByValue: true })
      if (result.result?.value) return result.result.value
    } catch { /* fall through to scripting */ }

    // Fallback: chrome.scripting (works without debugger attach)
    const value = await this.scriptingExecute(tabId, expression)
    if (!value) throw new Error(`Element not found: ${selector}`)
    return value
  }
}
