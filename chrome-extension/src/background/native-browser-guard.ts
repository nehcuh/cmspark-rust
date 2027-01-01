import { nativeDownload, discardDownloads, directCapable } from "./native-download"
import { nativePicture, reviewCapable, discardPictures } from "./native-picture"
import {
  browserSiteTarget,
  getBrowserDocumentGeneration,
  verifyLiveBrowserSiteTarget,
} from "./browser-site-target"
import { articleOrigin } from "./native-article"
import { mailtoSource, plainMailto } from "./native-mailto"
import { taskWindows } from "./task-windows"
import { requestedAddress } from "../utils/web-request"

type Result = { success: boolean; dispatched?: boolean; outcome_unknown?: boolean; proven_not_dispatched?: boolean; receipt_v2?: boolean; error?: string; data?: any; tab_id?: number }
type Client = {
  desktopBrowserConnectionCurrent(): () => boolean
  isNativeDesktop(): boolean
  supportsV2Capability?(cap: string): boolean
  send(data: object): boolean
}
export type ToolConnection = {
  current(): boolean; native: boolean; navigationKey?: unknown; outbound?: boolean
  boundCurrent?: boolean; boundWindow?: boolean; background?: boolean; readonlyTargetGuard?: boolean
  supportsV2?: (cap: string) => boolean
}
type Bridge = { execute(name: string, params: Record<string, any>, scope: unknown, context: unknown, connection: ToolConnection): Promise<Result> }

const changed: Result = { success: false, error: "SITE_TARGET_UNAVAILABLE", dispatched: false, proven_not_dispatched: true }
const postDispatchChanged: Result = { success: false, error: "SITE_TARGET_UNAVAILABLE", dispatched: true, outcome_unknown: true }
const reads = new Set(["get_page_text","get_visible_page_structure","get_element_info","get_interactive_snapshot","wait_for"])
const numbered = new Set(["get_element_info","click","dblclick","hover","select_option","type","navigate","activate_link","fill_form","drag_and_drop"])
const actions = new Set(["press_key","scroll","scroll_to","close_tab", ...numbered])

type ExpectedDestination = {tabId?: number; url:string; current:() => boolean}
const destinations = new Set<ExpectedDestination>()

// A normal panel may read a background page. An external assistant must
// re-request access after the user switches away, even to a same-origin tab.
// Keep this state in the authenticated worker and never expose its keys.
const outboundTools = new Set(["get_page_text","get_interactive_snapshot","wait_for","click","type","navigate"])
type SharedTab = { windowId: number; key: string; until: number; current: () => boolean }
const shared = new Map<number,SharedTab>()
let selectionEpoch = 0

export function outboundSelectionChanged(info: chrome.tabs.TabActiveInfo) {
  selectionEpoch++
  const revoke: number[] = []
  for (const [id,selection] of shared) {
    if (!selection.current() || selection.until <= Date.now()) shared.delete(id)
    else if (selection.windowId === info.windowId && id !== info.tabId) {
      shared.delete(id)
      revoke.push(id)
    }
  }
  return revoke
}

function sharedTarget(tabId: number, key: unknown) {
  const s = shared.get(tabId)
  return !!s && s.current() && s.until > Date.now() && s.key === key
}

async function activeShare(tabId: number, key: unknown) {
  if (!sharedTarget(tabId,key)) return false
  try {
    const tab = await chrome.tabs.get(tabId)
    return tab.id === tabId && tab.active && !tab.discarded && !tab.incognito && !tab.pendingUrl &&
      tab.windowId === shared.get(tabId)?.windowId && sharedTarget(tabId,key)
  } catch { return false }
}

// The confirmation center may be the focused popup. Only the last
// ordinary Chrome window can supply a current webpage.
async function currentPage(): Promise<chrome.tabs.Tab[]> {
  const window = await chrome.windows.getLastFocused({windowTypes:["normal"]})
  if (window.type !== "normal" || window.incognito || window.state === "minimized" ||
      typeof window.id !== "number" || window.id < 0) return []
  const tabs = await chrome.tabs.query({active:true,windowId:window.id})
  return tabs.length === 1 && tabs[0].windowId === window.id && tabs[0].active && !tabs[0].incognito &&
    !tabs[0].discarded && !tabs[0].pendingUrl ? tabs : []
}

/** The user's original current-page target must survive the time spent
 * reviewing. An opaque keyed token covers window-independent tab id, route,
 * query and document generation. No URL or page text is sent at this stage. */
export async function pinCurrentPage(): Promise<string | undefined> {
  return (await nativeSiteHint())?.pin
}

export async function nativeSiteHint() {
  const [tab] = await currentPage()
  if (!tab || !tab.id || taskWindows.busy(tab.id)) return
  const site = await target(tab)
  if (site) return { hostname: site.hostname, context_tab_id: tab.id, pin: site.navigation_key }
}

async function expecting(connection:ToolConnection, tabId:number|undefined, url:string, run:()=>Promise<Result>, allowParams = false) {
  let parsed:URL
  try { parsed=new URL(url) } catch { return changed }
  if (!["http:","https:"].includes(parsed.protocol) || parsed.username || parsed.password ||
      parsed.href !== url || (!allowParams && url !== parsed.origin + parsed.pathname)) return changed
  const pending = {tabId,url,current:connection.current}
  destinations.add(pending)
  try { return await run() } finally { destinations.delete(pending) }
}

// The desktop needs only the tab ID to revoke a grant. Echo the already
// reviewed URL solely when matching an in-flight navigation receipt, and set
// `closed: true` on `chrome.tabs.onRemoved` so delayed capacity tracking releases
// manually closed tabs cleanly (`R37-P2-03`).
export function nativeNavigationSignal(tabId:number, url?:string, closed?:boolean) {
  shared.delete(tabId)
  discardPictures(tabId)
  discardDownloads(tabId)
  if (closed === true) {
    return {type:"tab.navigated",tabId,closed:true}
  }
  for (const dest of destinations) {
    if (url === dest.url && (dest.tabId === undefined || dest.tabId === tabId) && dest.current()) {
      return {type:"tab.navigated",tabId,url:dest.url}
    }
  }
  return {type:"tab.navigated",tabId}
}

// This is the only WS tool execution entry. The connection is captured before
// asynchronous work starts, not when the page result is ready for delivery.
export async function runConnectedTool(client: Client, bridge: Bridge, msg: any,
  log: (level: "info" | "warn" | "error", event: string, details: Record<string, unknown>) => void) {
  const current = client.desktopBrowserConnectionCurrent()
  if (!current()) return
  const native = client.isNativeDesktop()
  const meta = { tool_call_id:msg.tool_call_id, tool_name:msg.tool_name }
  const frame = { type:"tool.result", tool_call_id:msg.tool_call_id }
  log("info","extension.tool.start",meta)
  const supportsV2 = (cap: string) => client.supportsV2Capability?.(cap) === true
  try {
    const rawResult = await bridge.execute(msg.tool_name,msg.params,msg.locator_scope,msg.task_context,
      {current, native, navigationKey:msg.navigation_key, supportsV2,
        ...(native && msg.bound_current === true ? {boundCurrent:true} : {}),
        ...(native && msg.bound_window === true ? {boundWindow:true} : {}),
        ...(native && msg.outbound === true ? {outbound:true} : {})})
    if (!current()) return
    const v2Receipt = native && supportsV2("receipt_v2")
    let result = rawResult
    if (v2Receipt && rawResult && typeof rawResult === "object") {
      result = { ...rawResult, receipt_v2: true }
    } else if (native && !v2Receipt && rawResult?.success === true) {
      if (msg.tool_name === "press_key" || msg.tool_name === "close_tab") {
        result = { success: true }
      } else if (
        msg.tool_name === "browser_download" &&
        rawResult.data &&
        typeof rawResult.data === "object" &&
        !Array.isArray(rawResult.data) &&
        "dispatched" in rawResult.data
      ) {
        const { dispatched: _dataDispatched, ...legacyData } = rawResult.data
        const { dispatched: _rootDispatched, ...legacyRoot } = rawResult
        result = { ...legacyRoot, data: legacyData }
      }
    }
    log(result?.success === true ? "info" : "warn","extension.tool.finish",{...meta, success:result?.success === true})
    if (current()) client.send({...frame,result})
  } catch (e: any) {
    if (!current()) return
    log("error","extension.tool.exception",meta)
    if (current()) client.send({...frame,error:{message:native ? "浏览器未确认执行结果" : e?.message || String(e)}})
  }
}

async function target(tab: chrome.tabs.Tab) {
  if (!tab.url || tab.url.length > 4096 || tab.pendingUrl || tab.incognito || tab.discarded === true || !tab.id || tab.id < 1) return
  try {
    const parsed = new URL(tab.url)
    if (parsed.username || parsed.password || !["http:","https:"].includes(parsed.protocol)) return
    return await browserSiteTarget(tab.id, tab.url)
  } catch { return }
}

async function matches(tabId: number, key: unknown) {
  if (!Number.isSafeInteger(tabId) || tabId < 1 || typeof key !== "string" || !/^[0-9a-f]{64}$/.test(key)) return false
  try {
    const before = await chrome.tabs.get(tabId)
    if (before.id !== tabId || before.discarded === true || (await target(before))?.navigation_key !== key) return false
    const generation = getBrowserDocumentGeneration(tabId)
    const after = await chrome.tabs.get(tabId)
    // A same-URL reload during the final lookup must invalidate the read too.
    return after.id === tabId && after.url === before.url && !after.pendingUrl && !after.incognito &&
      after.discarded !== true && generation !== undefined && getBrowserDocumentGeneration(tabId) === generation
  } catch { return false }
}

// The approval may be in our Cockpit popup. Limit the comparison to the
// active tab of the last normal window, never a hidden or background page.
async function activeComparison(tabId:number) {
  try {
    const [tab,win]=await Promise.all([chrome.tabs.get(tabId),chrome.windows.getLastFocused({windowTypes:["normal"]})])
    return tab.active && !tab.discarded && tab.windowId===win.id && win.type==="normal" && win.state!=="minimized"
      && /^https:\/\/github\.com\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+\/compare\/[a-f0-9]{40}\.\.[a-f0-9]{40}$/.test(tab.url || "")
  } catch { return false }
}

export type ArticleReview = (id: number) => Promise<boolean>
type CreateArticle = (url: string, windowId: number, review: ArticleReview) => Promise<Result>

// Require the same foreground source in the last normal window, including
// after live snapshot verification. The Cockpit itself may be a popup.
async function articleSource(id: number, destination: string, key: unknown) {
  const [tab, win] = await Promise.all([chrome.tabs.get(id), chrome.windows.getLastFocused({windowTypes:["normal"]})])
  const source = articleOrigin(tab.url)
  if (!source || source === destination || !tab.active || tab.discarded ||
      tab.windowId !== win.id || win.type !== "normal" || win.state === "minimized" ||
      !await matches(id, key)) return
  return tab.windowId
}

async function openArticle(connection: ToolConnection, params: Record<string, any>,
  review: () => Promise<Result>, create?: CreateArticle): Promise<Result> {
  const {tabId, target_url:url} = params
  const pending = { success: false, proven_not_dispatched: true, error: "TASK_TAB_NOT_STARTED" }
  const destination = articleOrigin(url)
  if (!destination || !create || params.open_article !== true ||
      Object.keys(params).length !== 5 || !Object.hasOwn(params, "element_id")) return pending
  let createDispatched = false
  try {
    const windowId = await articleSource(tabId, destination, connection.navigationKey)
    if (windowId === undefined || !connection.current()) return pending
    const verified = await review()
    if (!verified.success || verified.data?.locator_kind !== "snapshot" || verified.data?.reviewed_article !== url ||
        !connection.current() || await articleSource(tabId, destination, connection.navigationKey) !== windowId ||
        !connection.current()) return pending
    return await expecting(connection, undefined, url, async () => {
      // BrowserBridge retains its creation claim while we recheck both tabs.
      // Only it can hand off or safely retire a tab after a failed recheck.
      let checked: number | undefined
      createDispatched = true
      const created = await create(url, windowId, async id => {
        if (!Number.isSafeInteger(id) || id <= 0 || id === tabId || !connection.current() ||
            await articleSource(tabId, destination, connection.navigationKey) !== windowId) return false
        const tab = await chrome.tabs.get(id)
        if (!connection.current() || tab.id !== id || tab.url !== url || tab.status !== "complete" || tab.active ||
            tab.incognito || tab.pendingUrl || tab.discarded || tab.windowId !== windowId) return false
        checked = id
        return true
      })
      const id = created.data?.id
      const physicalTabId = typeof id === "number" ? id : (typeof (created as { tab_id?: unknown }).tab_id === "number" ? (created as { tab_id: number }).tab_id : undefined)
      if (created.success !== true) {
        if (created.error === "TASK_TAB_ROLLED_BACK") {
          return physicalTabId !== undefined
            ? {success:false,dispatched:true,error:"TASK_TAB_ROLLED_BACK",tab_id:physicalTabId}
            : {success:false,dispatched:true,error:"TASK_TAB_ROLLED_BACK"}
        }
        if (created.error === "TASK_TAB_RETAINED") {
          return physicalTabId !== undefined
            ? {success:false,error:"TASK_TAB_RETAINED",tab_id:physicalTabId}
            : {success:false,error:"TASK_TAB_RETAINED"}
        }
        if (
          physicalTabId === undefined &&
          created.proven_not_dispatched === true &&
          created.dispatched === false &&
          created.outcome_unknown !== true
        ) {
          return changed
        }
        return physicalTabId !== undefined ? {...postDispatchChanged,tab_id:physicalTabId} : postDispatchChanged
      }
      if (!connection.current() || checked === undefined || id !== checked || created.data?.url !== url) {
        return physicalTabId !== undefined ? {...postDispatchChanged,tab_id:physicalTabId} : postDispatchChanged
      }
      // Only attest the address Chrome reports. No content inspection or task
      // claim, and no title, redirected address or navigation key in the result.
      return {
        success: true,
        dispatched: true,
        data: {
          id,
          target_url: url,
          status: "complete",
          locator_kind: "snapshot",
          opened_background: true,
          dispatched: "navigate",
        },
      }
    })
  } catch { return createDispatched ? postDispatchChanged : changed }
}

// Run after TabQueue, not before. This is an additional guard for native
// calls. Numbered actions still require the live isolated-world document,
// backend node, one-use lease, layout, accessibility and occlusion checks.
export async function withToolConnection(connection: ToolConnection | undefined, tool: string,
  params: Record<string, any>, run: () => Promise<Result>, attach?:()=>Promise<void>,
  createArticle?: CreateArticle): Promise<Result> {
  if (!connection) return run()
  if (!connection.current()) return changed
  if (!connection.native) {
    if (connection.readonlyTargetGuard) {
      const tid = typeof params?.tabId === "number" ? params.tabId : undefined
      if (!tid || !(await matches(tid, connection.navigationKey))) {
        return { success: false, error: "target_changed" }
      }
    }
    return run()
  }
  if (connection.boundWindow && !connection.background) return changed
  if (connection.boundCurrent && ((await currentPage())[0]?.id !== params.tabId || !connection.current())) return changed
  const currentOnly = params.current_only === true
  if (currentOnly && (connection.outbound || !["list_tabs","get_page_text"].includes(tool))) return changed
  if (tool === "list_tabs" && params.__site_context_tab_id === undefined) {
    if (Object.keys(params).length !== (currentOnly ? 1 : 0)) return changed
    const data = []
    const observed = selectionEpoch
    const candidates = new Map<number,SharedTab>()
    const source = currentOnly ? await currentPage() : await chrome.tabs.query(connection.outbound ? {active:true} : {})
    for (const tab of source) {
      if (tab.id && taskWindows.busy(tab.id)) continue
      if (connection.outbound && (!tab.active || tab.discarded || !Number.isInteger(tab.windowId) || tab.windowId < 0)) continue
      const site = await target(tab)
      if (!connection.current()) return changed
      if (currentOnly && connection.navigationKey !== undefined && site?.navigation_key !== connection.navigationKey) return changed
      if (!site) continue
      // The keyed fingerprint covers query and fragment. Neither leaves
      // the worker. Rust retains the fingerprint locally, outside the model.
      if (connection.outbound) {
        candidates.set(site.tab_id,{windowId:tab.windowId,key:site.navigation_key,until:Date.now()+180000,current:connection.current})
      }
      data.push({id:tab.id, url:site.url, title:currentOnly ? "" : tab.title, active:tab.active, navigation_key:site.navigation_key,
        ...(connection.outbound ? {outbound_ready:true} : {}),
        ...(mailtoSource(tab) ? {mailto_links:true} : {}),
        ...(tab.active && !tab.discarded && articleOrigin(tab.url) ? {article_source:true} : {}),
        ...(directCapable(tab) ? { direct_text: true } : {}),
        ...(reviewCapable(tab) ? { picture_review:true } : {}),
        ...(!connection.outbound && typeof chrome.scripting?.executeScript==="function" ? {isolated_controls:true} : {}),
        horizontal_scroll:typeof chrome.scripting?.executeScript === "function"})
      if (data.length === 64) break
    }
    if (connection.outbound) {
      if (observed !== selectionEpoch || !connection.current()) return changed
      for (const [id,s] of shared) if (!s.current() || s.until <= Date.now()) shared.delete(id)
      if (shared.size + candidates.size > 256) return changed
      for (const [id,s] of candidates) shared.set(id,s)
    }
    return {success:true,data}
  }
  if (connection.outbound && (!outboundTools.has(tool) || params.review_comparison !== undefined ||
      params.open_article !== undefined || params.mailto_links !== undefined || params.article_links !== undefined ||
      plainMailto(params.target_url) || !sharedTarget(params.tabId,connection.navigationKey))) return changed
  if (params.__enterprise_guard !== undefined) return changed
  if (tool === "list_tabs") return run()
  if (tool==="browser_download" || tool==="downloads_find") {
    if (!await matches(params.tabId,connection.navigationKey) || !connection.current()) return changed
    // Only BrowserBridge's real pre-queue download lock may start this path.
    const {__downloadBusyPreAcquired,...request}=params
    if ((tool==="browser_download") !== (__downloadBusyPreAcquired===true)) return changed
    return nativeDownload(connection,tool,request,()=>matches(params.tabId,connection.navigationKey))
  }
  if (tool==="screenshot" || tool==="analyze_image") {
    if (!attach || !await matches(params.tabId,connection.navigationKey) || !connection.current()) return changed
    return nativePicture(connection,tool,params,()=>matches(params.tabId,connection.navigationKey),attach)
  }
  if (tool === "create_tab") {
    // A fresh ticket from the native host for the exact user destination.
    // This variant never carries a page grant or an outbound task. Old hosts
    // and the model-facing path retain the reviewed homepage contract below.
    if (Object.hasOwn(params, "requested_url")) {
      if (connection.outbound || connection.navigationKey !== undefined || Object.keys(params).length !== (params.task_window === true ? 5 : 4) ||
          params.requested_url !== true || params.active !== false || params.wait_for_load !== true ||
          !requestedAddress(params.url)) return changed
      return expecting(connection, undefined, params.url, run)
    }
    // Controlled parameterized `create_tab` (`param_nav_v2`): requires negotiated v2
    // capability, reviewed source tab on same HTTPS origin, and never leaks raw query/fragment.
    if (params.param_nav_v2 === true) {
      if (!connection.supportsV2?.("param_nav_v2") || connection.outbound ||
          Object.keys(params).length !== 4 || params.active !== false || params.wait_for_load !== true ||
          typeof params.url !== "string" || params.url.length > 2048 || typeof connection.navigationKey !== "string") {
        return changed
      }
      let parsed: URL
      try { parsed = new URL(params.url) } catch { return changed }
      if (parsed.protocol !== "https:" || parsed.username || parsed.password) return changed
      const tabs = await chrome.tabs.query({})
      for (const tab of tabs) {
        if (!connection.current()) return changed
        const site = await target(tab)
        if (site?.navigation_key !== connection.navigationKey || site.origin !== parsed.origin) continue
        if (!await matches(site.tab_id, connection.navigationKey) || !connection.current()) return changed
        return expecting(connection, undefined, parsed.href, run, true)
      }
      return changed
    }
    // Only the homepage of the *reviewed* HTTPS source, never an arbitrary
    // URL (or another tab on the same site after the source navigated).
    if (Object.keys(params).length !== 3 || params.active !== false || params.wait_for_load !== true ||
        typeof params.url !== "string" || !params.url.startsWith("https://") ||
        typeof connection.navigationKey !== "string") return changed
    const tabs = await chrome.tabs.query({})
    for (const tab of tabs) {
      if (!connection.current()) return changed
      const site = await target(tab)
      if (site?.navigation_key !== connection.navigationKey || site.origin + "/" !== params.url) continue
      if (!await matches(site.tab_id,connection.navigationKey) || !connection.current()) return changed
      return expecting(connection,undefined,params.url,run)
    }
    return changed
  }
  if (tool === "close_tab" && (Object.keys(params).length !== 2 ||
      params.__task_tab_cleanup?.automatic !== true ||
      params.__task_tab_cleanup.navigation_key !== connection.navigationKey)) return changed
  // A malformed native request must not enter the legacy free-form
  // locator, URL or modifier paths. The snapshot code validates all IDs.
  if (numbered.has(tool) && !Object.hasOwn(params,"snapshot_id")) return changed
  if (tool === "activate_link") {
    if (!connection.supportsV2?.("activate_link_v2") || connection.outbound ||
        !["resolve", "execute"].includes(params.phase)) return changed
  }
  if (tool === "press_key") {
    if (params.key === "Enter") {
      if (!connection.supportsV2?.("focused_enter_v2") || connection.outbound ||
          !Object.hasOwn(params, "snapshot_id") || !["resolve_enter", "execute_enter"].includes(params.phase)) {
        return changed
      }
    } else if (!["PageUp","PageDown"].includes(params.key) ||
      (params.code !== undefined && params.code !== params.key) ||
      Object.keys(params).some(k => !["tabId","key","code"].includes(k))) return changed
  }
  const horizontal = (tool === "scroll" || tool === "scroll_to") && Object.hasOwn(params,"deltaX")
  if (tool === "scroll" || tool === "scroll_to") {
    const delta = horizontal ? params.deltaX : params.deltaY
    if (Object.keys(params).length !== 2 || !Number.isSafeInteger(delta) || !delta || Math.abs(delta) > 1200) return changed
  }
  if ((!reads.has(tool) && !actions.has(tool)) || !await matches(params.tabId,connection.navigationKey) ||
      !connection.current()) return changed
  // The active-window checks below can yield after the document was verified.
  const readGeneration = reads.has(tool) ? getBrowserDocumentGeneration(params.tabId) : undefined
  const readTargetCurrent = () => !reads.has(tool) ||
    (readGeneration !== undefined && getBrowserDocumentGeneration(params.tabId) === readGeneration)
  if (connection.outbound && (!await activeShare(params.tabId,connection.navigationKey) || !connection.current())) return changed
  if (tool === "navigate" && Object.hasOwn(params, "open_article")) {
    return openArticle(connection, params, run, createArticle)
  }
  if (tool === "navigate" && plainMailto(params.target_url)) {
    // A draft request never changes the expected destination of this tab.
    // No tab.navigated signal may include its address.
    if (Object.keys(params).length !== 4 || !Object.hasOwn(params, "element_id") ||
        !mailtoSource(await chrome.tabs.get(params.tabId)) || !connection.current()) return changed
    const result = await run()
    if (!connection.current() || !result.success) return connection.current() ? result : changed
    const data = result.data
    if (data?.dispatched !== "navigate" || data.target_url !== params.target_url ||
        data.locator_kind !== "snapshot" || data.effect_verified !== false) return changed
    return {success:true,data:{dispatched:"navigate",target_url:params.target_url,locator_kind:"snapshot",effect_verified:false}}
  }
  const stillCurrent = async () => {
    const [tab] = await currentPage()
    return tab?.id === params.tabId && connection.current()
  }
  if (currentOnly && (params.review_comparison !== undefined || !await stillCurrent())) return changed
  const comparison=tool==="get_page_text" && params.review_comparison===true
  if (comparison && (Object.keys(params).some(k=>!["tabId","review_comparison","__thread_id"].includes(k)) ||
      !await activeComparison(params.tabId) || !connection.current())) return changed
  if (tool === "navigate" && params.param_nav_v2 === true && !connection.supportsV2?.("param_nav_v2")) {
    return changed
  }
  if (!readTargetCurrent()) return changed
  const result:Result = tool === "navigate"
    ? await expecting(connection,params.tabId,params.target_url,run, params.param_nav_v2 === true)
    : await run()
  if (result.outcome_unknown === true) return result
  const isActionDispatched = !reads.has(tool) && result.dispatched === true
  const lostAfterDispatch = () => isActionDispatched ? postDispatchChanged : changed
  if (!connection.current() || ((reads.has(tool) || horizontal) && !await matches(params.tabId,connection.navigationKey))) return lostAfterDispatch()
  if ((currentOnly || connection.boundCurrent && reads.has(tool)) && !await stillCurrent()) return lostAfterDispatch()
  if (connection.outbound && reads.has(tool) && (!await activeShare(params.tabId,connection.navigationKey) || !connection.current())) return lostAfterDispatch()
  if (!readTargetCurrent()) return changed
  if (tool==="get_page_text" && result.success && result.data && typeof result.data==="object") {
    // The ordinary text approval never carries the optional comparison.
    const {codeComparison,review_comparison,...plain}=result.data
    if (!comparison) return connection.current()?{...result,data:plain}:changed
    if (!codeComparison || typeof plain.text!=="string" || !Array.isArray(plain.threats_removed) ||
        plain.threats_removed.length || plain.provenance?.truncated!==false ||
        !["cdp","isolated"].includes(plain.provenance?.channel) ||
        new TextEncoder().encode(plain.text + JSON.stringify(codeComparison)).length>24*1024 ||
        !await activeComparison(params.tabId) || !await matches(params.tabId,connection.navigationKey)) return changed
    return connection.current()?{...result,data:{...plain,codeComparison,review_comparison:true}}:changed
  }
  return connection.current() ? result : lostAfterDispatch()
}

// Legacy scroll defaults a missing/zero deltaY to 500, may dispatch a wheel
// event and can fall back to PageDown. Keep the horizontal path isolated:
// bind to the verified document and its route, scroll once, no input events.
export async function nativeHorizontalScroll(connection: ToolConnection, tabId: number, delta: number): Promise<Result> {
  const notDispatched = { success: false, proven_not_dispatched: true, error: "SITE_TARGET_UNAVAILABLE" }
  const unknownOutcome = (error: string): Result => ({
    success: false,
    dispatched: true,
    outcome_unknown: true,
    error,
  })
  if (!connection.native || !connection.current() || !Number.isSafeInteger(delta) || !delta || Math.abs(delta) > 1200) {
    return notDispatched
  }
  let dispatchedWrite = false
  try {
    const frames = await chrome.scripting.executeScript({
      target:{tabId, frameIds:[0]}, world:"ISOLATED", func:() => location.href,
    })
    const page = frames[0] as { frameId?: number; documentId?: string; result?: unknown; error?: unknown } | undefined
    if (frames.length !== 1 || !page || page.error !== undefined || page.frameId !== 0 || !page.documentId || typeof page.result !== "string" || !page.result ||
        (await browserSiteTarget(tabId,page.result))?.navigation_key !== connection.navigationKey ||
        !await matches(tabId,connection.navigationKey) || !connection.current()) return notDispatched
    dispatchedWrite = true
    const results = await chrome.scripting.executeScript({
      target:{tabId, documentIds:[page.documentId]}, world:"ISOLATED", args:[page.result,delta],
      func:(expected:string, dx:number) => {
        if (window !== top || location.href !== expected || !document.body ||
            document.querySelector('dialog[open],[aria-modal="true"]')) return null
        let target: Element | null = null
        let area = 0
        const elements = document.body.getElementsByTagName("*")
        for (let i=0; i < Math.min(elements.length, 1024); ++i) {
          const el = elements[i]
          if (!(el instanceof HTMLElement) || el.clientWidth < 80 || el.clientHeight < 40 ||
              el.scrollWidth <= el.clientWidth || el.isContentEditable ||
              el.closest('input,textarea,select,button,[aria-hidden="true"],[inert],[role="textbox"]') ||
              !["auto","scroll","overlay"].includes(getComputedStyle(el).overflowX) ||
              !el.checkVisibility({checkOpacity:true,checkVisibilityCSS:true})) continue
          const r = el.getBoundingClientRect()
          const left=Math.max(0,r.left), right=Math.min(innerWidth,r.right)
          const upper=Math.max(0,r.top), lower=Math.min(innerHeight,r.bottom)
          if (left>=right || upper>=lower || (right-left)*(lower-upper)<=area ||
              !el.contains(document.elementFromPoint((left+right)/2,(upper+lower)/2))) continue
          target=el
          area=(right-left)*(lower-upper)
        }
        if (!target) {
          target=document.scrollingElement
          if (!target || target.scrollWidth <= target.clientWidth ||
              ["hidden","clip"].includes(getComputedStyle(target).overflowX)) return false
        }
        const before = target.scrollLeft
        target.scrollBy({left:dx,top:0,behavior:"instant"})
        return target.scrollLeft !== before
      },
    })
    const row = results[0] as { frameId?: number; documentId?: string; result?: unknown; error?: unknown } | undefined
    if (!connection.current() || results.length !== 1 || !row || row.error !== undefined || row.frameId !== 0 || row.documentId !== page.documentId ||
        typeof row.result !== "boolean") {
      return unknownOutcome("SCROLL_OUTCOME_UNKNOWN: horizontal_scroll_invalid_receipt")
    }
    return {success:true, dispatched:true, data:{axis:"x",deltaRequested:delta,moved:row.result}}
  } catch {
    return dispatchedWrite
      ? unknownOutcome("SCROLL_OUTCOME_UNKNOWN: horizontal_scroll_threw")
      : notDispatched
  }
}

function safeOriginRecoveryUrl(raw: unknown): string | undefined {
  if (typeof raw !== "string") return undefined
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 2048) return undefined
  try {
    const parsed = new URL(trimmed)
    if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || parsed.username || parsed.password) {
      return undefined
    }
    // Preserve `parsed.hash` verbatim so distinct SPA hash routes (e.g.
    // `#/order/31` vs `#/order/42`) NEVER collapse onto each other (`R46-P1-11`).
    return parsed.href
  } catch {
    return undefined
  }
}

function safeOriginNavigationKey(raw: unknown): string | undefined {
  if (typeof raw !== "string") return undefined
  const trimmed = raw.trim()
  return /^[0-9a-f]{16,128}$/i.test(trimmed) ? trimmed : undefined
}

async function resolveOriginRecoveryTab(params: {
  tabId?: unknown
  url?: unknown
  navigationKey?: unknown
}): Promise<
  | {
      ok: true
      tab: chrome.tabs.Tab
      tabId: number
      url?: string
      navigationKey: string
      generation: number
    }
  | {
      ok: false
      error: "origin_target_missing" | "origin_tab_closed" | "target_changed" | "origin_identity_insufficient"
      tabId?: number
      url?: string
      message: string
    }
> {
  const validTabId =
    typeof params.tabId === "number" && Number.isSafeInteger(params.tabId) && params.tabId > 0
      ? params.tabId
      : undefined
  const validUrl = safeOriginRecoveryUrl(params.url)
  const validNavKey = safeOriginNavigationKey(params.navigationKey)

  if (validTabId !== undefined) {
    // Require verifiable originating document identity (`navigationKey` or `url`) before
    // automatic focus or read-only inspection — a legacy tab-only frame without either
    // cannot distinguish the original document from a replacement navigation and MUST
    // fall back to explicit manual verification (`R49-P1-11`).
    if (validNavKey === undefined && validUrl === undefined) {
      return {
        ok: false,
        error: "origin_identity_insufficient",
        tabId: validTabId,
        message: "缺少原页面文档身份校验信息，无法自动定位或复查，请手动打开原页面核对结果。",
      }
    }
    try {
      const tab = await chrome.tabs.get(validTabId)
      if (tab && tab.id === validTabId && !tab.incognito) {
        const liveUrl = safeOriginRecoveryUrl(tab.url)
        // A discarded tab reloads when activated (Chrome tabs API), so NEVER auto-focus
        // or auto-read a discarded originating tab (`R55-P1-09`).
        if (tab.discarded === true) {
          return {
            ok: false,
            error: "target_changed",
            tabId: validTabId,
            ...(validUrl !== undefined ? { url: validUrl } : liveUrl ? { url: liveUrl } : {}),
            message: "原操作标签页已被休眠释放，激活会重新加载页面；已停止自动操作，请手动核对结果。",
          }
        }
        // If an originating URL was recorded alongside `tabId`, verify the tab is STILL
        // on that exact document URL (including query + SPA hash route) before focusing
        // or reading — never read/display Order 42 when recovering Order 31 (`R47-P1-10`).
        if (validUrl !== undefined && (!liveUrl || liveUrl !== validUrl || tab.pendingUrl)) {
          return {
            ok: false,
            error: "target_changed",
            tabId: validTabId,
            url: validUrl,
            message: "原操作标签页已跳转到其他页面，已停止自动操作，请手动打开原页面核对结果。",
          }
        }
        // Always capture & pin the live document generation (`navigation_key`) during
        // initial resolution (and verify against any caller-supplied `navigationKey`) so
        // pre-window and post-window checks catch same-URL reloads across ALL modes
        // (`R48-P1-10`, `R55-P1-08`).
        const verified = !tab.pendingUrl
          ? await verifyLiveBrowserSiteTarget(validTabId, tab.url)
          : undefined
        if (
          !verified ||
          (validNavKey !== undefined && verified.target.navigation_key !== validNavKey)
        ) {
          return {
            ok: false,
            error: "target_changed",
            tabId: validTabId,
            ...(validUrl ? { url: validUrl } : {}),
            message: "原操作标签页已跳转、文档已重载或已被休眠释放，已停止自动操作，请手动核对原目标页面。",
          }
        }
        return {
          ok: true,
          tab: verified.tab,
          tabId: validTabId,
          url: liveUrl ?? validUrl,
          navigationKey: validNavKey ?? verified.target.navigation_key,
          generation: verified.generation,
        }
      }
    } catch {
      /* originating tab was closed */
    }
    // NEVER redirect recovery to a different open tab when the originating tab ID is
    // closed or unavailable — distinct orders/sessions on the same site must never
    // become interchangeable (`R45-P1-07`).
    return {
      ok: false,
      error: "origin_tab_closed",
      tabId: validTabId,
      ...(validUrl !== undefined ? { url: validUrl } : {}),
      message: "原操作标签页已关闭，无法自动定位；请手动打开原页面核对结果。",
    }
  }

  if (validUrl && typeof chrome.tabs?.query === "function") {
    try {
      const allTabs = await chrome.tabs.query({})
      // Evaluate ALL non-incognito tabs holding OR navigating toward `validUrl` FIRST
      // (including outgoing `url === validUrl && pendingUrl`, incoming `pendingUrl === validUrl`,
      // and `discarded === true` tabs) so neither a migrating nor a discarded tab can silently
      // substitute a duplicate stable tab (`R45-P1-07`, `R50-P1-07`, `R51-P1-07`, `R52-P1-09`, `R55-P1-09`)!
      const allUrlMatches = (Array.isArray(allTabs) ? allTabs : []).filter((t) => {
        if (!t || typeof t.id !== "number" || t.id <= 0 || t.incognito) {
          return false
        }
        const safeCommitted = typeof t.url === "string" ? safeOriginRecoveryUrl(t.url) : undefined
        const safePending =
          typeof t.pendingUrl === "string" ? safeOriginRecoveryUrl(t.pendingUrl) : undefined
        return safeCommitted === validUrl || safePending === validUrl
      })
      const stableUrlMatches = allUrlMatches.filter(
        (t) =>
          !t.pendingUrl &&
          t.discarded !== true &&
          typeof t.url === "string" &&
          safeOriginRecoveryUrl(t.url) === validUrl,
      )
      if (validNavKey !== undefined) {
        const keyMatched: Array<{ tab: chrome.tabs.Tab; generation: number }> = []
        for (const candidate of stableUrlMatches) {
          if (!candidate.id || !candidate.url) continue
          const verified = await verifyLiveBrowserSiteTarget(candidate.id, candidate.url)
          if (verified && verified.target.navigation_key === validNavKey) {
            keyMatched.push({ tab: verified.tab, generation: verified.generation })
          }
        }
        if (keyMatched.length === 1 && keyMatched[0]!.tab.id) {
          const match = keyMatched[0]!
          if (getBrowserDocumentGeneration(match.tab.id!) !== match.generation) {
            return {
              ok: false,
              error: "target_changed",
              tabId: match.tab.id!,
              url: validUrl,
              message: "原操作标签页文档身份已变化，已停止自动操作，请手动核对原目标页面。",
            }
          }
          return {
            ok: true,
            tab: match.tab,
            tabId: match.tab.id!,
            url: safeOriginRecoveryUrl(match.tab.url) ?? validUrl,
            navigationKey: validNavKey,
            generation: match.generation,
          }
        }
        if (allUrlMatches.length > 0) {
          return {
            ok: false,
            error: "target_changed",
            url: validUrl,
            message: "原操作标签页已跳转、文档已重载或已被休眠释放，已停止自动操作，请手动核对原目标页面。",
          }
        }
      } else {
        // Pure URL-only recovery without `navigationKey`: if ANY matching tab is
        // actively navigating away (`pendingUrl` set) OR discarded (`discarded === true`),
        // fail closed immediately as `target_changed` — NEVER select a discarded tab or
        // substitute a duplicate (`R55-P1-09`)!
        if (allUrlMatches.some((t) => Boolean(t.pendingUrl) || t.discarded === true)) {
          return {
            ok: false,
            error: "target_changed",
            url: validUrl,
            message: "原操作标签页正在跳转或已被休眠释放，已停止自动操作，请手动核对原目标页面。",
          }
        }
        if (allUrlMatches.length === 1 && allUrlMatches[0]!.id) {
          const match = allUrlMatches[0]!
          // Pin the initially resolved document generation immediately (`R55-P1-08`) and
          // verify BOTH tab stability AND unchanged monotonic generation synchronously after
          // `chrome.tabs.get` (`R57-P1-14`, `R58-P1-12`).
          const verified = match.url
            ? await verifyLiveBrowserSiteTarget(match.id!, match.url)
            : undefined
          if (!verified) {
            return {
              ok: false,
              error: "target_changed",
              tabId: match.id!,
              url: validUrl,
              message: "原操作标签页文档身份已变化，已停止自动操作，请手动核对原目标页面。",
            }
          }
          return {
            ok: true,
            tab: verified.tab,
            tabId: match.id!,
            url: safeOriginRecoveryUrl(verified.tab.url) ?? validUrl,
            navigationKey: verified.target.navigation_key,
            generation: verified.generation,
          }
        }
      }
    } catch {
      /* ignore lookup failure */
    }
  }

  if (validTabId !== undefined || validUrl !== undefined) {
    return {
      ok: false,
      error: "origin_tab_closed",
      ...(validTabId !== undefined ? { tabId: validTabId } : {}),
      ...(validUrl !== undefined ? { url: validUrl } : {}),
      message: "原操作标签页已关闭，无法自动定位；请手动打开原页面核对结果。",
    }
  }
  return {
    ok: false,
    error: "origin_target_missing",
    message: "未记录原操作标签页，已避免误切当前页面；请手动切换到目标页面核对。",
  }
}

/**
 * Focus ONLY the originating tab of an OutcomeUnknown operation — NEVER blindly
 * reactivate whichever unrelated active tab the user switched to (`R44-P1-06`).
 */
export async function focusOutcomeUnknownTab(params: {
  tabId?: unknown
  url?: unknown
  navigationKey?: unknown
}): Promise<{ ok: boolean; tabId?: number; url?: string; error?: string; message?: string }> {
  const resolved = await resolveOriginRecoveryTab(params)
  if (!resolved.ok) return resolved
  const suppliedNavKey =
    typeof params.navigationKey === "string" && /^[0-9a-f]{64}$/.test(params.navigationKey.trim())
      ? params.navigationKey.trim()
      : undefined
  const expectedUrl = safeOriginRecoveryUrl(params.url) ?? resolved.url
  const pinnedNavKey = suppliedNavKey ?? resolved.navigationKey
  try {
    // 1. Pre-window single-tab identity check pinned to the INITIAL resolution's
    //    `pinnedNavKey` (`R54-P1-08`, `R54-P1-09`, `R55-P1-08`, `R55-P1-09`):
    //    rejects a same-URL reload OR tab discard occurring after initial resolution
    //    BEFORE calling `chrome.windows.update` across ALL 3 identity modes!
    const preWindowCheck = await resolveOriginRecoveryTab({
      tabId: resolved.tabId,
      url: expectedUrl,
      navigationKey: pinnedNavKey,
    })
    if (!preWindowCheck.ok) return preWindowCheck
    if (typeof resolved.tab.windowId === "number" && typeof chrome.windows?.update === "function") {
      // Do NOT swallow a rejected `windows.update` — surface `focus_failed` without
      // activating the tab or claiming success (`R56-P2-04`).
      await Promise.resolve(chrome.windows.update(resolved.tab.windowId, { focused: true }))
      // Re-verify originating tab ID + URL-only ambiguity + non-discarded generation
      // after focusing the window (`R48-P1-10`, `R49-P1-11`, `R55-P1-08`, `R55-P1-09`).
      const rechecked = await resolveOriginRecoveryTab(params)
      if (!rechecked.ok) return rechecked
      if (rechecked.tabId !== resolved.tabId || rechecked.navigationKey !== pinnedNavKey) {
        return {
          ok: false,
          error: "target_changed",
          tabId: resolved.tabId,
          ...(expectedUrl ? { url: expectedUrl } : {}),
          message: "原操作标签页已变化，已停止自动切换，请手动打开原页面核对结果。",
        }
      }
    }
    // 2. Final single-tab document-identity verification right before activation using
    //    `pinnedNavKey` (`R53-P1-06`, `R54-P1-08`, `R54-P1-09`): catches both second-scan
    //    reloads AND same-URL document replacement during `windows.update` across ALL
    //    recovery identity modes (URL+key, URL-only, tabId+URL)!
    const finalCheck = await resolveOriginRecoveryTab({
      tabId: resolved.tabId,
      url: expectedUrl,
      navigationKey: pinnedNavKey,
    })
    if (!finalCheck.ok) return finalCheck
    // Synchronously verify unchanged monotonic document generation right before activation (`R58-P1-12`).
    if (
      finalCheck.generation !== resolved.generation ||
      getBrowserDocumentGeneration(resolved.tabId) !== finalCheck.generation
    ) {
      return {
        ok: false,
        error: "target_changed",
        tabId: resolved.tabId,
        ...(expectedUrl ? { url: expectedUrl } : {}),
        message: "原操作标签页文档身份已变化，已停止自动切换，请手动打开原页面核对结果。",
      }
    }
    await Promise.resolve(chrome.tabs.update(resolved.tabId, { active: true }))
    return {
      ok: true,
      tabId: resolved.tabId,
      ...(expectedUrl ? { url: expectedUrl } : {}),
    }
  } catch {
    return {
      ok: false,
      error: "focus_failed",
      tabId: resolved.tabId,
      message: "切换原操作标签页失败，请手动切回原页面核对。",
    }
  }
}

/**
 * Perform a strictly read-only re-observation of the originating tab for an
 * OutcomeUnknown operation without touching any composer draft or running any
 * LLM turn / write tool (`DESIGN.md:134-136`, `R44-P1-06`).
 */
export async function reobserveOutcomeUnknownTab(
  bridge: Pick<Bridge, "execute"> | undefined,
  params: { tabId?: unknown; url?: unknown; navigationKey?: unknown },
): Promise<{
  ok: boolean
  readonly?: true
  tabId?: number
  title?: string
  url?: string
  snippet?: string
  error?: string
  message?: string
}> {
  const suppliedNavKey = safeOriginNavigationKey(params.navigationKey)
  const resolved = await resolveOriginRecoveryTab(params)
  if (!resolved.ok) return resolved
  const displayUrl = safeOriginRecoveryUrl(resolved.tab.url)
  if (!displayUrl) {
    return {
      ok: false,
      error: "unsupported_page_scheme",
      tabId: resolved.tabId,
      message: "原操作标签页当前不是可只读检查的 http(s) 页面，请手动切回核对。",
    }
  }
  const expectedNavKey = suppliedNavKey ?? resolved.navigationKey
  const beforeRawUrl = typeof resolved.tab.url === "string" ? resolved.tab.url : displayUrl
  const beforeVerified = await verifyLiveBrowserSiteTarget(resolved.tabId, beforeRawUrl)
  // Preserve caller-supplied OR initially resolved `navigationKey` and monotonic document
  // generation as authoritative across resolution, execution, and post-read verification
  // (`R52-P1-10`, `R55-P1-08`, `R57-P1-14`, `R58-P1-12`).
  if (
    !beforeVerified ||
    beforeVerified.generation !== resolved.generation ||
    beforeVerified.target.navigation_key !== expectedNavKey ||
    getBrowserDocumentGeneration(resolved.tabId) !== beforeVerified.generation
  ) {
    return {
      ok: false,
      error: "target_changed",
      tabId: resolved.tabId,
      url: displayUrl,
      message: "原操作标签页文档身份已变化或不可验证，请手动切回原页面核对。",
    }
  }
  const beforeTarget = beforeVerified.target
  if (!bridge) {
    return {
      ok: false,
      error: "bridge_unavailable",
      tabId: resolved.tabId,
      url: displayUrl,
      message: "当前无法连接页面只读检查桥接，请点击「打开并核对页面」手动查看。",
    }
  }
  try {
    const res = await bridge.execute(
      "get_page_text",
      { tabId: resolved.tabId },
      undefined,
      undefined,
      {
        current: () => true,
        native: false,
        navigationKey: expectedNavKey,
        readonlyTargetGuard: true,
      },
    )
    if (!res?.success) {
      return {
        ok: false,
        error: res?.error || "reobserve_failed",
        tabId: resolved.tabId,
        url: displayUrl,
        message: "只读复查未能读取原页面内容，请切回原页面手动确认。",
      }
    }
    // Verify provenance + live tab URL + live document generation (`navigation_key`)
    // after read (`R46-P1-10`, `R47-P1-10`, `R52-P1-10`): NEVER present text captured
    // before a navigation or same-URL document reload/replacement!
    const dataObj =
      res.data && typeof res.data === "object" && !Array.isArray(res.data)
        ? (res.data as { provenance?: any; comparison_refusal?: unknown })
        : undefined
    const prov = dataObj?.provenance
    const provenanceInvalid =
      dataObj?.comparison_refusal === "TARGET_CHANGED" ||
      (prov !== undefined &&
        (!prov ||
          typeof prov !== "object" ||
          prov.capture_status !== "eligible" ||
          !prov.target ||
          prov.target.tab_id !== resolved.tabId ||
          prov.target.origin !== beforeTarget.origin ||
          prov.target.navigation_key !== expectedNavKey))
    let afterTargetChanged = false
    if (!provenanceInvalid && typeof chrome.tabs?.get === "function") {
      try {
        const afterTab = await chrome.tabs.get(resolved.tabId)
        const afterDisplayUrl = safeOriginRecoveryUrl(afterTab?.url)
        const afterVerified =
          afterTab && !afterTab.incognito && !afterTab.pendingUrl && afterTab.discarded !== true
            ? await verifyLiveBrowserSiteTarget(resolved.tabId, afterTab.url)
            : undefined
        if (
          !afterTab ||
          afterTab.id !== resolved.tabId ||
          afterTab.incognito ||
          afterTab.discarded === true ||
          afterTab.pendingUrl ||
          !afterDisplayUrl ||
          afterDisplayUrl !== displayUrl ||
          !afterVerified ||
          afterVerified.generation !== resolved.generation ||
          afterVerified.target.origin !== beforeTarget.origin ||
          afterVerified.target.navigation_key !== expectedNavKey ||
          getBrowserDocumentGeneration(resolved.tabId) !== resolved.generation
        ) {
          afterTargetChanged = true
        }
      } catch {
        afterTargetChanged = true
      }
    }
    if (provenanceInvalid || afterTargetChanged) {
      return {
        ok: false,
        error: "target_changed",
        tabId: resolved.tabId,
        url: displayUrl,
        message: "只读复查期间原页面已发生跳转或文档已重载，已丢弃结果，请手动切回原页面核对。",
      }
    }
    const rawText =
      typeof res.data?.text === "string"
        ? res.data.text
        : typeof res.data === "string"
          ? res.data
          : ""
    const normalized = rawText.replace(/\s+/g, " ").trim()
    const snippet = normalized.length > 260 ? `${normalized.slice(0, 259)}…` : normalized
    return {
      ok: true,
      readonly: true,
      tabId: resolved.tabId,
      title: String(res.data?.title || resolved.tab.title || "").trim().slice(0, 120),
      url: displayUrl,
      snippet: snippet || "（页面当前无可提取正文）",
    }
  } catch {
    return {
      ok: false,
      error: "reobserve_failed",
      tabId: resolved.tabId,
      url: displayUrl,
      message: "只读复查原页面失败，请手动核对页面结果。",
    }
  }
}
