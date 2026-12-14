import { readMeetingFrame, RECORDING_REMOVALS } from "../voice/workbench-recording-store"
import type { FrameSource } from "../voice/meeting-visual-client"

/** Pair only consecutive, nonempty decision and action lists. Other sections
 * (including custom templates and tables) keep their original reading order. */
export function pairMeetingLists(body: HTMLElement) {
  for (const heading of Array.from(body.children)) {
    if (!/^H[1-6]$/.test(heading.tagName) || heading.textContent?.trim() !== "决议") continue
    const decisions = heading.nextElementSibling
    const actionsHeading = decisions?.nextElementSibling
    const actions = actionsHeading?.nextElementSibling
    if (!decisions?.matches("ul,ol") || actionsHeading?.tagName !== heading.tagName ||
        actionsHeading.textContent?.trim() !== "待办" || !actions?.matches("ul,ol")) continue
    if (actions.nextElementSibling && !/^H[1-6]$/.test(actions.nextElementSibling.tagName)) continue
    const pair = document.createElement("div")
    pair.className = "meeting-decisions-actions"
    const first = document.createElement("section")
    const second = document.createElement("section")
    heading.before(pair)
    first.append(heading, decisions)
    second.append(actionsHeading, actions)
    pair.append(first, second)
  }
}

export const PARALLEL_LIST_MIN_ITEMS = 4
const PARALLEL_ITEM_MAX_CHARS = 240

export type ParallelItem = { text: string; nested: boolean }

/** Several short sibling bullets read as parallel options; nested lists, tables,
 * code and figures need full width and keep the single-column reading order. */
export function isParallelList(items: readonly ParallelItem[]): boolean {
  return items.length >= PARALLEL_LIST_MIN_ITEMS &&
    items.every(item => !item.nested && item.text.length <= PARALLEL_ITEM_MAX_CHARS)
}

/** Add a column class to top-level parallel lists; CSS picks the count by width. */
export function columnizeParallelLists(body: HTMLElement) {
  for (const list of Array.from(body.children)) {
    if (!list.matches("ul,ol") || list.closest(".meeting-decisions-actions,table,blockquote,li")) continue
    const items = Array.from(list.children)
    if (!items.length || items.some(item => item.tagName !== "LI")) continue
    if (!isParallelList(items.map(item => ({
      text: item.textContent?.trim() || "",
      nested: !!item.querySelector("ul,ol,table,pre,img,figure"),
    })))) continue
    list.classList.add("meeting-list-columns")
  }
}

/** Only application-created citation buttons enter this projection, after Markdown sanitation. */
export function illustrateMeeting(body: HTMLElement, meetingId: string, sources: readonly FrameSource[]) {
  const groups = new Map<HTMLElement, Map<number, HTMLButtonElement>>()
  for (const citation of Array.from(body.querySelectorAll<HTMLButtonElement>("button[data-frame]"))) {
    const block = citation.closest<HTMLElement>("p,li")
    const index = Number(citation.dataset.frame)
    if (!block || block.closest("table") || !sources[index]) continue
    const entries = groups.get(block) ?? new Map<number, HTMLButtonElement>()
    if (!entries.has(index)) entries.set(index, citation)
    groups.set(block, entries)
  }
  if (!groups.size) return
  const figures = new Map<number, HTMLButtonElement[]>()
  const document = body.ownerDocument
  for (const [block, citations] of groups) {
    const row = document.createElement("div")
    row.className = "meeting-illustrated-point"
    const prose = document.createElement("div")
    if (block.tagName === "LI") {
      prose.append(...Array.from(block.childNodes))
      block.append(row)
    } else {
      block.replaceWith(row)
      prose.append(block)
    }
    const pictures = document.createElement("div")
    row.append(prose, pictures)
    for (const [index, citation] of citations) {
      const figure = document.createElement("figure")
      const button = document.createElement("button")
      button.type = "button"
      button.dataset.frame = String(index)
      button.setAttribute("aria-label", "查看" + citation.textContent)
      button.textContent = "读取本地截图…"
      const caption = document.createElement("figcaption")
      caption.textContent = citation.textContent + " · " + citation.title
      figure.append(button, caption)
      pictures.append(figure)
      const buttons = figures.get(index) ?? []
      buttons.push(button)
      figures.set(index, buttons)
    }
  }
  let active = true
  const started = new Set<number>()
  const removed = new Set<string>()
  const urls = new Map<number, string>()
  async function load(index: number) {
    if (started.has(index)) return
    started.add(index)
    const source = sources[index]
    const frame = await readMeetingFrame(meetingId, source).catch(() => undefined)
    if (!active || removed.has(source.recordingId)) return
    const buttons = figures.get(index)!
    if (!frame) {
      for (const button of buttons) button.textContent = "本机无匹配截图"
      return
    }
    const url = URL.createObjectURL(frame.blob)
    urls.set(index, url)
    for (const button of buttons) {
      const img = document.createElement("img")
      img.alt = ""
      img.loading = "lazy"
      img.width = frame.width
      img.height = frame.height
      img.src = url
      button.replaceChildren(img)
    }
  }
  const channel = typeof BroadcastChannel !== "undefined" ? new BroadcastChannel(RECORDING_REMOVALS) : null
  if (channel) channel.onmessage = ({ data }) => {
    removed.add(data)
    for (const [index, buttons] of figures) {
      if (sources[index].recordingId !== data) continue
      for (const button of buttons) button.textContent = "本机无匹配截图"
      const url = urls.get(index)
      if (url) { URL.revokeObjectURL(url); urls.delete(index) }
    }
  }
  const observer = typeof IntersectionObserver === "undefined" ? null : new IntersectionObserver(entries => {
    for (const entry of entries) if (entry.isIntersecting) {
      observer?.unobserve(entry.target)
      void load(Number((entry.target as HTMLButtonElement).dataset.frame))
    }
  }, { rootMargin: "250px" })
  for (const [index, buttons] of figures) {
    if (observer) buttons.forEach(button => observer.observe(button))
    else void load(index)
  }
  return () => {
    active = false
    observer?.disconnect()
    channel?.close()
    for (const url of urls.values()) URL.revokeObjectURL(url)
  }
}
