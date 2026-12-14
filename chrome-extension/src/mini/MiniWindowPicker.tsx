import { useEffect, useRef, useState, type ReactNode } from 'react'
import { selectWindowFrame } from '../sidepanel/components/personal-workspace/WindowScreenshotImport'

type Preview = { image: string; signal: AbortSignal }

/** No screenshot or model invocation on mount. The only source is the user's
 * transient window picker. A discarded preview also retires its private port. */
export function MiniWindowPicker({ title, localOnly, children }: {
  title: string; localOnly: boolean; children: (frame: Preview) => ReactNode
}) {
  const owner = useRef<AbortController>()
  const [preview, setPreview] = useState<Preview>()
  const [pending, setPending] = useState(false)
  const [error, setError] = useState('')
  const available = !!navigator.mediaDevices?.getDisplayMedia && typeof HTMLVideoElement !== 'undefined' &&
    typeof HTMLVideoElement.prototype.requestVideoFrameCallback === 'function'

  function discard() {
    owner.current?.abort()
    owner.current = undefined
    setPreview(undefined)
    setPending(false)
    setError('')
  }
  useEffect(() => {
    document.title = title + ' · CMspark'
    window.addEventListener('pagehide', discard)
    return () => {
      window.removeEventListener('pagehide', discard)
      owner.current?.abort()
    }
  }, [title])

  async function pick() {
    if (!available || owner.current) return
    const control = new AbortController()
    owner.current = control
    setPending(true)
    setError('')
    try {
      const frame = await selectWindowFrame(control.signal, localOnly ? 6 : 4)
      if (!control.signal.aborted) setPreview({ image: frame.slice(frame.indexOf(',') + 1), signal: control.signal })
    } catch (err) {
      if (!control.signal.aborted) {
        owner.current = undefined
        setError(err instanceof Error && err.name !== 'NotAllowedError' ? err.message : '选窗已取消，或系统未允许共享窗口。')
      }
    } finally { if (!control.signal.aborted) setPending(false) }
  }

  if (preview) return <>
    <div className="mini-window-status">
      <span>已停止共享 · {localOnly ? '仅在此窗口预览' : '发送前请检查整张图'}</span>
      <button type="button" onClick={discard}>丢弃截图</button>
    </div>
    {children(preview)}
  </>
  return <main className="mini-tools mini-window-picker">
    <header><span className="mini-brand">CMspark Mini</span><h1>{title}</h1></header>
    <article>
      <svg width="48" height="48" viewBox="0 0 48 48" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
        <rect x="4" y="8" width="40" height="32" rx="5"/><path d="M4 17h40M10 13h2m3 0h2m9 10h-7v5m10 6h6v-5" strokeLinecap="round"/>
      </svg>
      <h2>选择一个窗口</h2>
      <p>Chrome 只取一帧，随后立即停止共享。请先隐藏密码、验证码和不想分享的内容。</p>
      <p>{localOnly ? '截图只在本页处理，可复制或保存为 PNG。' : '先预览整张截图。只有再次确认后，才会把截图发给页面显示的本机模型。'}</p>
      {available ? <button type="button" className="mini-primary" disabled={pending} onClick={() => void pick()}>
        {pending ? '等待选窗…' : '打开 Chrome 选窗器'}
      </button> : <p role="alert">当前浏览器不支持单窗截图。</p>}
      {error && <p role="alert">{error}</p>}
    </article>
  </main>
}
