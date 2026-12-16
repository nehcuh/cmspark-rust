import { nativeDownload, discardDownloads, directCapable } from "./native-download"
import { nativePicture, reviewCapable, discardPictures } from "./native-picture"
import { browserSiteTarget } from "./browser-site-target"
import { articleOrigin } from "./native-article"
import { mailtoSource, plainMailto } from "./native-mailto"
import { taskWindows } from "./task-windows"

type Result = { success: boolean; error?: string; data?: any }
type Client = {
  desktopBrowserConnectionCurrent(): () => boolean
  isNativeDesktop(): boolean
  send(data: object): boolean
}
export type ToolConnection = {
  current(): boolean; native: boolean; navigationKey?: unknown; outbound?: boolean
  boundCurrent?: boolean; boundWindow?: boolean; background?: boolean
}
type Bridge = { execute(name: string, params: Record<string, any>, scope: unknown, context: unknown, connection: ToolConnection): Promise<Result> }

const changed = {success:false, error:"SITE_TARGET_UNAVAILABLE"}
const reads = new Set(["get_page_text","get_visible_page_structure","get_element_info","get_interactive_snapshot","wait_for"])
const numbered = new Set(["get_element_info","click","dblclick","hover","select_option","type","navigate","fill_form","drag_and_drop"])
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

function requestedAddress(raw: unknown): boolean {
  if (typeof raw !== "string" || raw.length > 512 ||
      !/^https:\/\/(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}(?:\/[A-Za-z0-9._~-]+)*\/?$/.test(raw)) return false
  try {
    const url = new URL(raw)
    return url.href === raw && url.hostname.length <= 253 &&
      !url.hostname.split(".").some(label => label.startsWith("xn--")) &&
      !/\.(localhost|internal|local|test|onion|invalid|home|lan|arpa|example)$/.test(url.hostname)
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

async function expecting(connection:ToolConnection, tabId:number|undefined, url:string, run:()=>Promise<Result>) {
  let parsed:URL
  try { parsed=new URL(url) } catch { return changed }
  if (!["http:","https:"].includes(parsed.protocol) || parsed.username || parsed.password ||
      parsed.href !== url || url !== parsed.origin + parsed.pathname) return changed
  const pending = {tabId,url,current:connection.current}
  destinations.add(pending)
  try { return await run() } finally { destinations.delete(pending) }
}

// The desktop needs only the tab ID to revoke a grant. Echo the already
// reviewed URL solely when matching an in-flight navigation receipt.
export function nativeNavigationSignal(tabId:number, url?:string) {
  shared.delete(tabId)
  discardPictures(tabId)
  discardDownloads(tabId)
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
  try {
    const result = await bridge.execute(msg.tool_name,msg.params,msg.locator_scope,msg.task_context,
      {current, native, navigationKey:msg.navigation_key,
        ...(native && msg.bound_current === true ? {boundCurrent:true} : {}),
        ...(native && msg.bound_window === true ? {boundWindow:true} : {}),
        ...(native && msg.outbound === true ? {outbound:true} : {})})
    if (!current()) return
    log(result?.success === true ? "info" : "warn","extension.tool.finish",{...meta, success:result?.success === true})
    if (current()) client.send({...frame,result})
  } catch (e: any) {
    if (!current()) return
    log("error","extension.tool.exception",meta)
    if (current()) client.send({...frame,error:{message:native ? "浏览器未确认执行结果" : e?.message || String(e)}})
  }
}

async function target(tab: chrome.tabs.Tab) {
  if (!tab.url || tab.url.length > 4096 || tab.pendingUrl || tab.incognito || !tab.id || tab.id < 1) return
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
    if (before.id !== tabId || (await target(before))?.navigation_key !== key) return false
    const after = await chrome.tabs.get(tabId)
    return after.id === tabId && after.url === before.url && !after.pendingUrl && !after.incognito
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
  const pending = {success:false,error:"TASK_TAB_NOT_STARTED"}
  const destination = articleOrigin(url)
  if (!destination || !create || params.open_article !== true ||
      Object.keys(params).length !== 5 || !Object.hasOwn(params, "element_id")) return pending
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
      if (created.success !== true) {
        if (created.error === "TASK_TAB_ROLLED_BACK") return {success:false,error:"TASK_TAB_ROLLED_BACK"}
        return created.error === "TASK_TAB_RETAINED" ? {success:false,error:"TASK_TAB_RETAINED"} : changed
      }
      if (!connection.current() || checked === undefined || id !== checked || created.data?.url !== url) return changed
      // Only attest the address Chrome reports. No content inspection or task
      // claim, and no title, redirected address or navigation key in the result.
      return {success:true,data:{id,target_url:url,status:"complete",locator_kind:"snapshot",opened_background:true}}
    })
  } catch { return changed }
}

// Run after TabQueue, not before. This is an additional guard for native
// calls. Numbered actions still require the live isolated-world document,
// backend node, one-use lease, layout, accessibility and occlusion checks.
export async function withToolConnection(connection: ToolConnection | undefined, tool: string,
  params: Record<string, any>, run: () => Promise<Result>, attach?:()=>Promise<void>,
  createArticle?: CreateArticle): Promise<Result> {
  if (!connection) return run()
  if (!connection.current()) return changed
  if (!connection.native) return run()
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
  if (tool === "press_key" && (!["PageUp","PageDown"].includes(params.key) ||
      (params.code !== undefined && params.code !== params.key) ||
      Object.keys(params).some(k => !["tabId","key","code"].includes(k)))) return changed
  const horizontal = (tool === "scroll" || tool === "scroll_to") && Object.hasOwn(params,"deltaX")
  if (tool === "scroll" || tool === "scroll_to") {
    const delta = horizontal ? params.deltaX : params.deltaY
    if (Object.keys(params).length !== 2 || !Number.isSafeInteger(delta) || !delta || Math.abs(delta) > 1200) return changed
  }
  if ((!reads.has(tool) && !actions.has(tool)) || !await matches(params.tabId,connection.navigationKey) ||
      !connection.current()) return changed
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
  const result:Result = tool === "navigate"
    ? await expecting(connection,params.tabId,params.target_url,run)
    : await run()
  if (!connection.current() || ((reads.has(tool) || horizontal) && !await matches(params.tabId,connection.navigationKey))) return changed
  if ((currentOnly || connection.boundCurrent && reads.has(tool)) && !await stillCurrent()) return changed
  if (connection.outbound && reads.has(tool) && (!await activeShare(params.tabId,connection.navigationKey) || !connection.current())) return changed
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
  return connection.current() ? result : changed
}

// Legacy scroll defaults a missing/zero deltaY to 500, may dispatch a wheel
// event and can fall back to PageDown. Keep the horizontal path isolated:
// bind to the verified document and its route, scroll once, no input events.
export async function nativeHorizontalScroll(connection: ToolConnection, tabId: number, delta: number): Promise<Result> {
  if (!connection.native || !connection.current() || !Number.isSafeInteger(delta) || !delta || Math.abs(delta) > 1200) return changed
  try {
    const frames = await chrome.scripting.executeScript({
      target:{tabId, frameIds:[0]}, world:"ISOLATED", func:() => location.href,
    })
    const page = frames[0]
    if (frames.length !== 1 || page.frameId !== 0 || !page.documentId || !page.result ||
        (await browserSiteTarget(tabId,page.result))?.navigation_key !== connection.navigationKey ||
        !await matches(tabId,connection.navigationKey) || !connection.current()) return changed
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
    const row = results[0]
    if (!connection.current() || results.length !== 1 || row.frameId !== 0 || row.documentId !== page.documentId ||
        typeof row.result !== "boolean") return changed
    return {success:true, data:{axis:"x",deltaRequested:delta,moved:row.result}}
  } catch { return changed }
}
