import { browserSiteTarget, forgetBrowserDocument, getBrowserDocumentGeneration, verifyLiveBrowserSiteTarget } from "./browser-site-target"
import { newTempUserMessageId } from "../utils/temp-message-id"
import type { ToolConnection } from "./native-browser-guard"
import type { TaskTabOwner } from "./task-tabs"

type WindowTask = {
  tab: number
  win: number
  owner: TaskTabOwner
  current: () => boolean
  expires: number
  key: string
  running: boolean
  origin: string
  completed?: boolean
  handoff?: string
  checking?: boolean
  verification?: boolean
}

const allowed = new Set(["get_page_text","get_visible_page_structure","get_interactive_snapshot",
  "get_element_info","wait_for","click","select_option","type"])
const denied = { success:false, error:"TASK_WINDOW_STOPPED" }
const changed = {ok:false,error:"请在刚接手的任务窗口打开侧栏，回到原网站的结果页后再核对。"}
const expired = {ok:false,error:"任务窗口或连接已变化，请手动核对结果。"}

// Runs in the isolated top frame. Only a boolean leaves this check. Never
// inspect field values, challenge text, or the contents of a sign-in frame.
function readyForRead(origin:string) {
  if (location.origin !== origin || document.readyState !== "complete") return false
  const controls = document.querySelectorAll(
    'input[type="password"],input[autocomplete~="one-time-code" i],input[autocomplete~="current-password" i],'+
    'input[name*="otp" i],input[id*="otp" i],input[placeholder*="验证码"],input[aria-label*="验证码"],'+
    'input[name*="verification_code" i],input[placeholder*="verification code" i],input[autocomplete~="new-password" i],'+
    '[id*="captcha" i],[name*="captcha" i],iframe[src*="captcha" i],iframe[src*="challenges.cloudflare.com" i]'
  )
  return !Array.from(controls).some(control=>control.getClientRects().length>0)
}

/** One explicitly requested page per task. The visible window remains the
 * user's after completion, failure or adoption. Never close any window. */
export class TaskWindows {
  private active = new Map<number, WindowTask>()
  private opening = new Map<string, { stopped: boolean }>()
  private notify: (t: WindowTask, abort: boolean) => void = () => {}

  listen(notify: (t: WindowTask, abort: boolean) => void) {
    this.notify = notify
    chrome.windows.onFocusChanged.addListener(win => {
      for (const t of this.active.values()) if (t.win === win) this.adopt(t)
    })
    chrome.tabs.onActivated.addListener(({tabId,windowId}) => {
      for (const t of this.active.values()) if (t.win === windowId && t.tab !== tabId) this.release(t, true)
    })
    chrome.tabs.onDetached.addListener(tab => this.forget(tab))
    chrome.tabs.onRemoved.addListener(tab => this.forget(tab))
    chrome.tabs.onUpdated.addListener((tab, change) => {
      if (change.pinned || change.discarded) return this.forget(tab)
      const t = this.active.get(tab)
      if (t && (change.status === "loading" || change.url)) {
        // Navigation may require sign-in. Revoke the original document and
        // keep just the ability to bring its window forward for the user.
        forgetBrowserDocument(tab)
        if (!t.running) return
        t.running = false
        this.notify(t,t.current())
      }
    })
  }
  // A login gate can appear without any navigation, even while a wait or
  // snapshot is in flight. Check both sides of the tool and withhold its result.
  async checkPage(tab:number, current:()=>boolean) {
    const t = this.active.get(tab)
    if (!t?.running || !current()) return false
    let safe = false
    try {
      const result = await chrome.scripting.executeScript({
        target:{tabId:tab,frameIds:[0]},world:"ISOLATED",func:readyForRead,args:[t.origin],
      })
      safe = result.length===1 && result[0].frameId===0 && !!result[0].documentId && result[0].result===true
    } catch { /* No readable top document. */ }
    if (!current() || !t.running || this.active.get(tab)!==t) return false
    if (safe) return true
    t.running=false
    t.verification=true
    t.key=""
    t.expires=Date.now()+180000
    forgetBrowserDocument(tab)
    this.notify(t,true)
    return false
  }
  private find(thread: string) {
    return [...this.active.values()].find(t => t.owner.thread_id === thread)
  }
  private adopt(t: WindowTask) {
    if (t.handoff || this.active.get(t.tab) !== t) return
    if (t.completed || !t.current() || t.expires <= Date.now()) return this.release(t,true)
    // Invalidate the old execution before bringing the window forward.
    // Only the tab identity and original origin survive authentication.
    const running = t.running
    t.running = false
    t.key = ""
    t.handoff = crypto.randomUUID()
    t.expires = Date.now()+180000
    forgetBrowserDocument(t.tab)
    if (running) this.notify(t,true)
  }
  private release(t: WindowTask, abort: boolean) {
    if (this.active.get(t.tab) !== t) return
    this.active.delete(t.tab)
    if (t.running) {
      forgetBrowserDocument(t.tab)
      this.notify(t, abort && t.current())
    }
    t.running = false
  }
  private forget(tab: number) {
    const t = this.active.get(tab)
    if (t) this.release(t, true)
  }
  disconnect() {
    for (const pending of this.opening.values()) pending.stopped = true
    for (const t of this.active.values()) this.release(t, false)
  }
  finish(thread: string, completed = false) {
    const pending = this.opening.get(thread)
    if (pending) pending.stopped = true
    const t = this.find(thread)
    if (t && completed) {
      t.completed = true
      if (t.handoff) return this.release(t,false)
    }
    if (t?.running) {
      // Disable even a delayed call that has already passed the host before
      // finishing. A later ordinary conversation needs a new page observation.
      t.running = false
      forgetBrowserDocument(t.tab)
      this.notify(t,false)
    }
  }
  token(thread:string) {
    const t = this.find(thread)
    if (t && t.current() && t.expires > Date.now()) return t.owner.execution_id
  }
  busy(tab: number) { return this.active.get(tab)?.running === true }
  state(thread: string) {
    const t = this.find(thread)
    if (t && (!t.current() || t.expires <= Date.now())) this.release(t, false)
    if (this.opening.has(thread)) return "opening"
    return !t || this.active.get(t.tab) !== t ? "idle" : t.running ? "running" : t.handoff ? "handoff" : t.verification ? "verification" : "retained"
  }
  discard(thread:string) {
    const t = this.find(thread)
    if (t && !t.running) this.release(t,false)
  }
  handoff(thread:string) {
    if (this.state(thread)!=="handoff") return
    const t=this.find(thread)
    if (t?.handoff) return {id:t.handoff,origin:t.origin}
  }
  async verifyHandoff(thread:string, id:string, afterRun:string|null,
      currentPage:()=>Promise<{context_tab_id:number;pin:string}|undefined>,
      send:(frame:Record<string,unknown>)=>boolean|Promise<boolean>) {
    const t = this.find(thread)
    if (!id || !t || t.checking || this.handoff(thread)?.id !== id) return expired
    t.checking = true
    try {
      const tab = await chrome.tabs.get(t.tab)
      if (!tab.url || !tab.active || tab.windowId!==t.win || tab.incognito || tab.discarded ||
          tab.pendingUrl || tab.pinned || tab.status!=="complete") return changed
      const url = new URL(tab.url)
      if (url.protocol!=="https:" || url.origin!==t.origin || url.username || url.password) return changed
      const first = await verifyLiveBrowserSiteTarget(t.tab,tab.url)
      const initialPin = await currentPage()
      if (!first || !first.tab.active || first.tab.pinned || first.tab.windowId!==t.win ||
          initialPin?.context_tab_id!==t.tab || initialPin.pin!==first.target.navigation_key ||
          getBrowserDocumentGeneration(t.tab)!==first.generation || this.handoff(thread)?.id!==id) return changed
      const results = await chrome.scripting.executeScript({
        target:{tabId:t.tab,frameIds:[0]},world:"ISOLATED",func:readyForRead,args:[t.origin],
      })
      if (results.length!==1 || results[0].frameId!==0 || !results[0].documentId || results[0].result!==true)
        return {ok:false,error:"请亲自在原网站完成登录或验证，等结果页加载完成后再核对。"}
      // The current-page protocol is permitted only when it independently
      // resolves to the exact handed-over tab and freshly checked document.
      const live = await verifyLiveBrowserSiteTarget(t.tab,tab.url)
      const pin = await currentPage()
      if (!live || !live.tab.active || live.tab.pinned || live.tab.windowId!==t.win || live.tab.status!=="complete" ||
          pin?.context_tab_id!==t.tab || !/^[0-9a-f]{64}$/.test(pin.pin) ||
          pin.pin!==first.target.navigation_key || pin.pin!==live.target.navigation_key ||
          getBrowserDocumentGeneration(t.tab)!==first.generation || this.handoff(thread)?.id!==id) return changed
      const clientMessageId = newTempUserMessageId(thread)
      if (!await send({type:"chat.create",id:clientMessageId,clientMessageId,thread_id:thread,
          ...(afterRun && {fleet_after_run_id:afterRun}),browser_source:pin.pin,browser_handoff:true,
          message:"读取当前网页，核对本次任务结果。只说明页面能证实的已完成项和未完成项，无法确认的标为待核实。"})) return {ok:false,error:"未确认桌面端已接收，请先查看对话记录。确认没有新任务后，可再次核对。"}
      this.release(t,false)
      return {ok:true}
    } catch { return changed }
    finally { t.checking=false }
  }
  async takeover(thread: string) {
    const t = this.find(thread)
    if (!t || !t.current() || t.expires<=Date.now()) return false
    this.adopt(t)
    const tab = await chrome.tabs.get(t.tab)
    if (tab.windowId !== t.win || !tab.active || tab.incognito || tab.pendingUrl || !t.current()) return false
    await chrome.windows.update(t.win, { focused: true })
    return true
  }
  async open(url: string, owner: TaskTabOwner, current: () => boolean, wait: (tab: number) => Promise<void>) {
    const thread = owner.thread_id
    const origin = new URL(url).origin
    for (const t of this.active.values()) {
      if (t.expires <= Date.now() || !t.current() || t.owner.thread_id === thread && !t.running) this.release(t, false)
    }
    if (this.active.size + this.opening.size >= 16 || this.find(thread) || this.opening.has(thread) || !current()) return denied
    const pending = { stopped:false }
    this.opening.set(thread, pending)
    const focused = new Set<number>()
    const onFocus = (id: number) => { focused.add(id) }
    chrome.windows.onFocusChanged.addListener(onFocus)
    try {
      const w = await chrome.windows.create({url, focused:false, type:"normal"})
      const id = w?.tabs?.length === 1 ? w.tabs[0].id : undefined
      if (!w || !w.id || w.id < 0 || w.focused || w.incognito || w.type !== "normal" ||
          !id || id < 1 || this.active.has(id) || pending.stopped || !current()) return denied
      await wait(id)
      const tab = await chrome.tabs.get(id)
      if (tab.id !== id || tab.windowId !== w.id || tab.incognito || tab.pendingUrl || tab.discarded ||
          tab.pinned || !tab.active || tab.status !== "complete") return denied
      if (tab.url !== url) {
        // A redirect may lead to a login form. Retain only the reveal
        // handle and requested origin, never a grant or redirect address.
        if (current() && !pending.stopped && !focused.has(w.id))
          this.active.set(id, { tab:id, win:w.id, owner, origin, current, expires:Date.now()+180000, key:"", running:false })
        return denied
      }
      const target = await browserSiteTarget(id, url)
      const [fresh,win] = await Promise.all([chrome.tabs.get(id),chrome.windows.get(w.id)])
      if (!target || target.url !== url || win.focused || fresh.id !== id || fresh.windowId !== w.id ||
          fresh.pendingUrl || fresh.url !== url || fresh.status !== "complete" || !fresh.active || fresh.pinned ||
          (await browserSiteTarget(id, url))?.navigation_key !== target.navigation_key ||
          !current() || focused.has(w.id) || pending.stopped) return denied
      this.active.set(id, { tab:id, win:w.id, owner, origin, current, expires:Date.now()+180000,
        key:target.navigation_key, running:true })
      if (!await this.checkPage(id, current)) return denied
      return { success:true, dispatched:true, data:{id,url,task_window:true,dispatched:"create_tab",task_tab:{token:crypto.randomUUID(),target}} }
    } catch { return denied }
    finally {
      this.opening.delete(thread)
      chrome.windows.onFocusChanged.removeListener(onFocus)
    }
  }
  async bind(tabId:number, name:string, owner:TaskTabOwner | undefined, connection:ToolConnection) {
    const task = this.active.get(tabId)
    if (!task?.running) return connection
    if (!connection.boundWindow || owner?.execution_id !== task.owner.execution_id || owner?.thread_id !== task.owner.thread_id ||
        !allowed.has(name) || connection.outbound || !connection.native || task.key !== connection.navigationKey) return
    const current = () => connection.current() && task.current() && task.running &&
      this.active.get(tabId) === task && Date.now() < task.expires
    const [win,tab] = await Promise.all([chrome.windows.get(task.win),chrome.tabs.get(tabId)])
    if (!current() || win.focused || win.incognito || tab.windowId !== task.win || !tab.active ||
        tab.pendingUrl || tab.discarded || tab.pinned || tab.incognito) {
      this.release(task, true)
      return
    }
    return { ...connection, current, background:true }
  }
}

export const taskWindows = new TaskWindows()
