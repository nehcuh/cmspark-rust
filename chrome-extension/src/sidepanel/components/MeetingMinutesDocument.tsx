import { useLayoutEffect, useMemo, useRef } from "react"
import { marked } from "marked"
import DOMPurify from "dompurify"
import type { FrameSource } from "../voice/meeting-visual-client"
import { columnizeParallelLists, illustrateMeeting, pairMeetingLists } from "./meeting-document-layout"

import { linkMeetingQuotes, type MeetingTurn } from "../voice/meeting-chapters"

export { turnTime, type MeetingTurn } from "../voice/meeting-chapters"

/** Render the saved Markdown, including custom templates. Only application-created
 * citation buttons can navigate to one of this meeting's verified sources. */
export function MeetingMinutesDocument({ meetingId, titleInWorkspace, title, markdown, generated, turns, sources, onFrame, onTurn }: {
  meetingId?: string | null; titleInWorkspace?: boolean; title: string; markdown: string; generated?: string; turns: MeetingTurn[]; sources?: FrameSource[]
  onFrame: (frame: FrameSource) => void; onTurn: (index: number) => void
}) {
  const body = useRef<HTMLDivElement>(null)
  const document = useMemo(() => {
    // Preserve source quotes containing Markdown or HTML characters verbatim.
    // Only literal citation tokens from the saved text may become source links.
    const quotes: string[] = []
    const prefix = "CMquote" + crypto.randomUUID().replaceAll("-", "") + "q"
    const masked = markdown.replace(/〔[^〔〕\r\n]+〕/gu, quote => {
      quotes.push(quote)
      return prefix + quotes.length + "q"
    })
    const fragment = DOMPurify.sanitize(marked.parse(masked, { async: false }) as string, {
      RETURN_DOM_FRAGMENT: true, ALLOW_DATA_ATTR: false,
      ALLOWED_TAGS: ["p", "br", "strong", "em", "del", "h1", "h2", "h3", "h4", "h5", "h6", "ul", "ol", "li", "blockquote", "pre", "code", "hr", "table", "thead", "tbody", "tr", "td", "th", "input"],
      ALLOWED_ATTR: ["type", "checked", "disabled", "start"],
    })
    const container = window.document.createElement("div")
    if (fragment) container.append(fragment)
    container.querySelectorAll("input").forEach(input => { input.type = "checkbox"; input.disabled = true })
    const headings = Array.from(container.querySelectorAll("h1,h2,h3,h4,h5,h6"))
    for (const heading of headings) if (heading.textContent === "TL;DR") heading.textContent = "会议概览"
    if (quotes.length) {
      const pattern = new RegExp("(" + prefix + "[0-9]+q)", "g")
      const walker = window.document.createTreeWalker(container, NodeFilter.SHOW_TEXT)
      const nodes: Text[] = []
      while (walker.nextNode()) if (walker.currentNode.textContent?.includes(prefix)) nodes.push(walker.currentNode as Text)
      for (const node of nodes) {
        const literal = !!node.parentElement?.closest("code,pre")
        const parts = node.data.split(pattern).map((part, index) => {
          if (index % 2 === 0) return part
          const quote = quotes[Number(part.slice(prefix.length, -1)) - 1]
          if (literal) return quote
          const citation = window.document.createElement("span")
          citation.textContent = quote
          linkMeetingQuotes(citation, turns, sources)
          return citation
        })
        node.replaceWith(...parts)
      }
    }
    pairMeetingLists(container)
    columnizeParallelLists(container)
    return { container, outline: headings.map(h => h.textContent || "") }
  }, [markdown, sources, turns])
  useLayoutEffect(() => {
    const element = body.current
    if (!element) return
    element.replaceChildren(...Array.from(document.container.cloneNode(true).childNodes))
    if (meetingId && sources?.length) return illustrateMeeting(element, meetingId, sources)
  }, [document, meetingId, sources])

  return <article className="meeting-document">
    {!titleInWorkspace && <header><h2>{title || "会议纪要"}</h2>
      {generated && Number.isFinite(Date.parse(generated)) && <time dateTime={generated}>{new Date(generated).toLocaleString()}</time>}
    </header>}
    {document.outline.length > 1 && <details className="meeting-outline"><summary>纪要大纲</summary>
      {document.outline.map((heading, index) => <button key={index} type="button" onClick={() =>
        body.current?.querySelectorAll("h1,h2,h3,h4,h5,h6")[index]?.scrollIntoView({ block: "start" })}>{heading}</button>)}
    </details>}
    <div ref={body} className="meeting-document-body" onClick={e => {
      const button = (e.target as HTMLElement).closest("button")
      if (button?.dataset.frame !== undefined && sources) onFrame(sources[Number(button.dataset.frame)])
      if (button?.dataset.turn !== undefined) onTurn(Number(button.dataset.turn))
    }} />
  </article>
}
