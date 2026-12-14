// Dedicated native review page. No shell, file picker, clipboard read or socket reconnect.
import { useEffect, useRef, useState } from "react"
import { TERMINAL_PORT_NAME } from "../background/terminal"
import { tokens } from "../sidepanel/ui/tokens"
import type { TerminalServerFrame } from "./wire"

type Link = { port: chrome.runtime.Port, id: string }

function parse(text: string) {
  try {
    if (!text || text.length > 96 * 1024) return
    const value = JSON.parse(text)
    if (!value || Array.isArray(value) || typeof value !== "object" ||
        new TextEncoder().encode(JSON.stringify(value)).byteLength > 64 * 1024) return
    return value
  } catch { return }
}

export function ReviewPanel({ thread, review }: { thread: string; review: string }) {
  const link = useRef<Link | null>(null)
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  const [prompt, setPrompt] = useState("")
  const [text, setText] = useState("")
  const [status, setStatus] = useState("")
  const [busy, setBusy] = useState(false)
  const [saved, setSaved] = useState(false)
  const report = parse(text)

  function release() {
    const old = link.current
    link.current = null
    clearTimeout(timer.current)
    old?.port.disconnect()
  }
  useEffect(() => release, [])

  function reset(message: string) {
    release()
    setStatus(message)
    setPrompt("")
    setBusy(false)
  }

  function open() {
    if (!thread || !review || busy || saved || link.current) return
    setBusy(true)
    setStatus("正在核对当前对话与评审范围…")
    try {
      const port = chrome.runtime.connect({ name: TERMINAL_PORT_NAME })
      const id = "term." + crypto.randomUUID()
      link.current = { port, id }
      port.onDisconnect.addListener(() => {
        const error = chrome.runtime.lastError?.message
        if (link.current?.port === port) reset(error || "桌面连接已中断，请返回原对话查看状态。")
      })
      port.onMessage.addListener((m: TerminalServerFrame) => {
        if (link.current?.port !== port || m.id && m.id !== id) return
        if (m.type === "terminal.error") {
          reset(m.error)
        } else if (m.type === "terminal.closed") {
          reset("本次评审连接已结束。")
        } else if (m.id === id && m.type === "terminal.opened" && m.review_id === review &&
                   m.platform === "review_only" && m.review_prompt) {
          clearTimeout(timer.current)
          timer.current = setTimeout(() => reset("评审窗口已过期。请重新核对范围。"), 15 * 60_000)
          setPrompt(m.review_prompt)
          setBusy(false)
          setStatus("")
        } else if (m.id === id && m.type === "terminal.review.received" && m.review_id === review) {
          setSaved(true)
          setText("")
          reset("桌面已保存报告。回执编号 " + m.receipt_id)
        }
      })
      timer.current = setTimeout(() => reset("未收到桌面响应，请检查连接。"), 10_000)
      port.postMessage({type:"terminal.review.open", id, thread_id:thread, review_id:review, user_gesture:true})
    } catch { reset("无法连接桌面，请从原对话重新打开。") }
  }

  function submit() {
    if (!link.current || !prompt || !report || busy || saved) return
    const { port, id } = link.current
    setBusy(true)
    setStatus("请在桌面「工作资源 → 程序与工具」核对全文。确认后才会保存。")
    clearTimeout(timer.current)
    timer.current = setTimeout(() => reset("确认超时，请返回原对话查看状态。"), 100_000)
    try {
      port.postMessage({type:"terminal.review.submit", id, report, user_gesture:true})
    } catch { reset("未收到桌面响应，请查看原对话。") }
  }

  return <main className="cm-report">
    <style>{`
      body{margin:0;background:${tokens.darkBg};color:${tokens.darkText}}
      .cm-report{max-width:810px;margin:auto;padding:5vh 24px 70px;font:15px/1.7 ${tokens.font}}
      .cm-report h1{font-size:27px;letter-spacing:.03em;margin:6px 0 14px}
      .cm-report h2{font-size:16px;margin-top:24px}
      .cm-report small{font:13px ${tokens.fontMono};color:${tokens.darkAccent};overflow-wrap:anywhere}
      .cm-report pre,.cm-report textarea{box-sizing:border-box;border:1px solid ${tokens.darkBorder};background:${tokens.darkElevated};
        color:inherit;white-space:pre-wrap;overflow-wrap:anywhere;width:100%;font:13px/1.65 ${tokens.fontMono};border-radius:12px;padding:18px}
      .cm-report textarea{min-height:180px;resize:vertical}
      .cm-report button{font:inherit;color:inherit;cursor:pointer;background:${tokens.darkElevated};border:1px solid ${tokens.darkBorder};
        border-radius:10px;padding:8px 16px;margin:12px 10px 0 0}
      .cm-report button:enabled:first-of-type{color:${tokens.darkBg};background:${tokens.darkAccent}}
      .cm-report button:disabled{opacity:.55;cursor:default}
      .cm-report :focus-visible{outline:2px solid ${tokens.darkAccent};outline-offset:3px}
      .cm-report [role=status]{color:${tokens.darkMuted};overflow-wrap:anywhere}
    `}</style>
    <small>CMspark　/　{review}</small>
    <h1>核对外部评审</h1>
    <p>仓库和提交身份未核验。这里只接收你粘贴的报告，不启动终端，也不读取文件。
      报告将保存在原对话中。模型读取全文需要单独授权。</p>
    {prompt && <>
      <h2>评审范围与报告模板</h2>
      <pre>{prompt}</pre>
      <label htmlFor="report">请先移除密钥、个人资料和本机路径，粘贴 JSON 对象。压缩后最多 64 KiB。</label>
      <textarea id="report" value={text} disabled={busy} spellCheck={false} autoComplete="off"
        maxLength={96 * 1024} onChange={e => setText(e.target.value)} />
      {text && !report && <p role="alert">请输入有效的 JSON 对象并检查大小。</p>}
      {report && <><h2>将发给桌面的完整内容</h2><pre>{JSON.stringify(report,null,2)}</pre></>}
    </>}
    {!saved && <div>
      {prompt ? <button disabled={!report || busy} onClick={submit}>提交桌面核对</button>
        : <button disabled={!thread || !review || busy} onClick={open}>打开评审范围</button>}
      {(busy || prompt) && <button onClick={() => reset("已结束本次连接，请返回原对话核对导入状态。")}>结束连接</button>}
    </div>}
    <p role="status">{status}</p>
  </main>
}
