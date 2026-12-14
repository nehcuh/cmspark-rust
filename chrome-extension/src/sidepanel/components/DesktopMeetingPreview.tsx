import { useEffect, useState } from "react"
import { readDesktopMeeting, type SharedText } from "../voice/desktop-meeting-share"

type Props = { id: string; title: string; started_at: string; disabled: boolean }

/** Deliberately separate from the editable meeting and its draft cache. */
export function DesktopMeetingPreview({id, title, started_at, disabled}: Props) {
  const [expanded, setExpanded] = useState(false)
  const [text, setText] = useState<SharedText | null | undefined>()
  useEffect(() => {
    if (!expanded || disabled) {
      setText(undefined)
      if (disabled) setExpanded(false)
      return
    }
    return readDesktopMeeting(id, setText)
  }, [id, expanded, disabled])

  return <article className="cm-meeting-readonly">
    <div className="cm-recent-meeting-row">
      <button className="cm-p-link" type="button" disabled={disabled} aria-expanded={expanded}
        onClick={() => setExpanded(previous => !previous)}>
        {title} · {new Date(started_at).toLocaleString()}
      </button>
      <span>临时只读</span>
    </div>
    {expanded && !disabled && <div>
      {text === undefined && <p role="status">正在读取本次分享…</p>}
      {text === null && <p role="status">本次分享已失效，请在桌面重新授权。</p>}
      {text && <div style={{ maxHeight: "48vh", overflowY: "auto", whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
        {text.minutes && <><h3>纪要</h3><p>{text.minutes}</p></>}
        <h3>转写</h3><p>{text.transcript}</p>
      </div>}
    </div>}
  </article>
}
