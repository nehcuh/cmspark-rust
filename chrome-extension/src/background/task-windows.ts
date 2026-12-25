import { browserSiteTarget, forgetBrowserDocument } from "./browser-site-target"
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
}

const allowed = new Set(["get_page_text","get_visible_page_structure","get_interactive_snapshot",
  "get_element_info","wait_for","click","select_option","type"])
const denied = { success:false, error:"TASK_WINDOW_STOPPED" }

/** One explicitly requested page per task. The visible window remains the
 * user's after completion, failure or adoption. Never close any window. */
export class TaskWindows {
  private active = new Map<number, WindowTask>()
  private opening = new Map<string, { stopped: boolean }>()
  private notify: (t: WindowTask, abort: boolean) => void = () => {}

  listen(notify: (t: WindowTask, abort: boolean) => void) {
    this.notify = notify
    chrome.windows.onFocusChanged.addListener(win => {
      for (const t of this.active.values()) if (t.win === win) this.release(t, true)
    })
    chrome.tabs.onActivated.addListener(({tabId,windowId}) => {
      for (const t of this.active.values()) if (t.win === windowId && t.tab !== tabId) this.release(t, true)
    })
    chrome.tabs.onDetached.addListener(tab => this.forget(tab))
    chrome.tabs.onRemoved.addListener(tab => this.forget(tab))
    chrome.tabs.onUpdated.addListener((tab, change) => {
      if (change.pinned || change.discarded) return this.forget(tab)
      const t = this.active.get(tab)
      if (t?.running && (change.status === "loading" || change.url)) {
        // Navigation may require sign-in. Revoke the original document and
        // keep just the ability to bring its window forward for the user.
        t.running = false
        forgetBrowserDocument(tab)
        this.notify(t,t.current())
      }
    })
  }
  private find(thread: string) {
    return [...this.active.values()].find(t => t.owner.thread_id === thread)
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
  finish(thread: string) {
    const pending = this.opening.get(thread)
    if (pending) pending.stopped = true
    const t = this.find(thread)
    if (t?.running) {
      // Disable even a delayed call that has already passed the host before
      // finishing. A later ordinary conversation needs a new page observation.
      t.running = false
      forgetBrowserDocument(t.tab)
      this.notify(t,false)
    }
  }
  busy(tab: number) { return this.active.get(tab)?.running === true }
  state(thread: string) {
    const t = this.find(thread)
    if (t && (!t.current() || t.expires <= Date.now())) this.release(t, false)
    if (this.opening.has(thread)) return "opening"
    return !t || this.active.get(t.tab) !== t ? "idle" : t.running ? "running" : "retained"
  }
  async takeover(thread: string) {
    const t = this.find(thread)
    if (!t) return false
    this.release(t, true)
    const tab = await chrome.tabs.get(t.tab)
    if (tab.windowId !== t.win || !tab.active || tab.incognito || tab.pendingUrl || !t.current()) return false
    await chrome.windows.update(t.win, { focused: true })
    return true
  }
  async open(url: string, owner: TaskTabOwner, current: () => boolean, wait: (tab: number) => Promise<void>) {
    const thread = owner.thread_id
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
        // A redirect may lead to a login form. Retain a reveal handle only,
        // never a content grant, navigation key or redirected address.
        if (current() && !pending.stopped && !focused.has(w.id))
          this.active.set(id, { tab:id, win:w.id, owner, current, expires:Date.now()+180000, key:"", running:false })
        return denied
      }
      const target = await browserSiteTarget(id, url)
      const [fresh,win] = await Promise.all([chrome.tabs.get(id),chrome.windows.get(w.id)])
      if (!target || target.url !== url || win.focused || fresh.id !== id || fresh.windowId !== w.id ||
          fresh.pendingUrl || fresh.url !== url || fresh.status !== "complete" || !fresh.active || fresh.pinned ||
          (await browserSiteTarget(id, url))?.navigation_key !== target.navigation_key ||
          !current() || focused.has(w.id) || pending.stopped) return denied
      this.active.set(id, { tab:id, win:w.id, owner, current, expires:Date.now()+180000,
        key:target.navigation_key, running:true })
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
