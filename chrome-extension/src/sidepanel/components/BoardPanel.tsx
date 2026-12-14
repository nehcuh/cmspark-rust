// ADR-016 Stage 4 — MissionBoard Facts / Intents / Hints list (trust badges)

import { useEffect, useState, useCallback, useRef } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import { submitBoardHint } from "../utils/board-hint-request"

import { readBoardView, type BoardView } from "../utils/board-view"

type HintSubmission = { controller: AbortController; threadId: string; selectionRevision: number }
type HintReceipt = { request: HintSubmission; result: Awaited<ReturnType<typeof submitBoardHint>>; submittedDraft: string; revision: number }

export function BoardPanel() {
  const { state } = useAgentStore()
  const [snapshot, setSnapshot] = useState<{ threadId: string; selectionRevision: number; board?: BoardView; stopRevision?: string; releaseKey?: string; readOnly?: boolean; child?: boolean }>()
  const loading = useRef("")
  const requestedAt = useRef(0)
  const [releasePending, setReleasePending] = useState(false)
  const [readError, setReadError] = useState("")
  const stopping = useRef("")
  const [stopPending,setStopPending] = useState(false)
  const [stopError,setStopError] = useState("")
  const [hint, setHint] = useState("")
  const [hintError, setHintError] = useState("")
  const [hintWaiting, setHintWaiting] = useState(false)
  const [hintReceipt, setHintReceipt] = useState<HintReceipt | null>(null)
  const threadId = state.activeThreadId
  const selectionRevision = state.activeThreadSelectionRevision
  const current = snapshot?.threadId === threadId && snapshot?.selectionRevision === selectionRevision ? snapshot : undefined
  const board = current?.board
  const drafts = useRef(new Map<string, string>())
  const previousThread = useRef(threadId)
  const owner = useRef({ threadId, selectionRevision })
  owner.current = { threadId, selectionRevision }
  const draft = useRef(hint); draft.current = hint
  const draftRevision = useRef(0)
  const pending = useRef<HintSubmission | null>(null)
  useEffect(() => () => {
    const request = pending.current; pending.current = null
    request?.controller.abort()
  }, [])
  useEffect(() => {
    const request = pending.current
    if (request && (request.threadId !== threadId || request.selectionRevision !== selectionRevision)) {
      request.controller.abort(); pending.current = null; setHintWaiting(false)
    }
    setHintError("")
    if (previousThread.current !== threadId) {
      const previous = previousThread.current
      if (previous && draft.current) drafts.current.set(previous, draft.current)
      else if (previous) drafts.current.delete(previous)
      previousThread.current = threadId
      draft.current = threadId ? drafts.current.get(threadId) || "" : ""
      draftRevision.current++
      setHint(draft.current)
    }
  }, [threadId, selectionRevision])

  // PacksPanel pattern: SW fire-and-forgets to Companion; response arrives as a
  // chrome.runtime.onMessage push (handleCompanionMessage forwards board.get).
  // Do not expect sendMessage callback to carry raw_board — SW only returns {ok:true}.
  const refresh = useCallback(() => {
    if (!threadId) return
    const id = "board-read:" + crypto.randomUUID()
    loading.current = id
    requestedAt.current = Date.now()
    const fail = () => {
      if (loading.current !== id) return
      loading.current = ""
      setReadError("无法连接工作区，请检查连接后刷新。")
    }
    try {
      chrome.runtime.sendMessage({ type: "board.get", id, thread_id: threadId }, ack => {
        if (chrome.runtime.lastError || ack?.ok === false) fail()
      })
    } catch { fail() }
  }, [threadId, selectionRevision])

  useEffect(() => {
    if (!threadId) return
    setReadError("")
    const onMsg = (msg: Record<string, unknown>) => {
      if (!msg || msg.thread_id !== threadId) return
      if (stopping.current && msg.id === stopping.current &&
          (msg.type === "board.stopped" || msg.type === "board.released" ||
           (msg.type === "error" && (msg.request_type === "board.stop" || msg.request_type === "board.release")))) {
        stopping.current = ""
        setStopPending(false)
        if (msg.type === "error") setStopError(msg.error === "BOARD_CHANGED" ?
          "进度已变化，请核对后重试。" : msg.error === "BOARD_NOT_OWNED" ? "另一窗口正在编辑这块任务板，请在原窗口交还编辑权。" : "请等当前任务和确认结束后再试。")
        refresh()
        return
      }
      if (!loading.current) return
      // The legacy host may omit the request ID on board.get.
      if (msg.id != null && msg.id !== loading.current) return
      if (msg.type !== "board.get" && !(msg.type === "error" && msg.request_type === "board.get")) return
      loading.current = ""
      const data = typeof msg.data === "object" && msg.data !== null ? msg.data as Record<string, unknown> : msg
      try {
        if (msg.error) throw Error("无法查看当前对话的任务板，请稍后刷新。")
        const raw = "raw_board" in msg ? msg.raw_board : "raw_board" in data ? data.raw_board : msg.board ?? data.board
        const stopRevision = typeof msg.stop_revision === "string" && /^[a-f0-9]{64}$/.test(msg.stop_revision) && msg.id != null
          ? msg.stop_revision : undefined
        const releaseKey = typeof msg.release_key === "string" && /^[0-9a-f-]{36}$/.test(msg.release_key) && msg.id != null ? msg.release_key : undefined
        const child = typeof msg.host_thread_id === "string" && msg.host_thread_id !== threadId
        const board = readBoardView(raw)
        setReadError("")
        setSnapshot({ threadId, selectionRevision, board, stopRevision, releaseKey, child, readOnly: child || msg.writable === false })
      } catch (error) {
        setReadError(error instanceof Error ? error.message : "读取任务板失败")
      }
    }
    chrome.runtime.onMessage.addListener(onMsg)
    refresh()
    const timer = setInterval(() => {
      // Never displace a manual refresh that started just before this tick.
      if (loading.current) {
        if (Date.now() - requestedAt.current < 15000) return
        setReadError("还没收到任务进度，正在重新连接…")
      }
      refresh()
    }, 5000)
    return () => {
      loading.current = ""
      clearInterval(timer)
      chrome.runtime.onMessage.removeListener(onMsg)
    }
  }, [refresh, threadId, selectionRevision])

  useEffect(() => {
    if (!hintReceipt) return
    setHintReceipt(null)
    const { request, result, submittedDraft, revision } = hintReceipt
    if (pending.current !== request) return
    pending.current = null; setHintWaiting(false)
    // Reconcile only after React commits the canonical selection. A Promise
    // continuation can run before queued A→B→A reducer actions render.
    if (request.controller.signal.aborted || threadId !== request.threadId ||
        selectionRevision !== request.selectionRevision || draftRevision.current !== revision ||
        draft.current !== submittedDraft) return
    if (result.ok === true) { draftRevision.current++; draft.current = ""; setHint(""); refresh() }
    else setHintError(result.error)
  }, [hintReceipt, threadId, selectionRevision, refresh])

  async function addHint() {
    const owned = owner.current
    const submittedDraft = draft.current, revision = draftRevision.current
    if (current?.readOnly || board?.status !== "open" || !owned.threadId || !submittedDraft.trim() || pending.current) return
    const request = { controller: new AbortController(), threadId: owned.threadId, selectionRevision: owned.selectionRevision }
    pending.current = request; setHintWaiting(true); setHintError("")
    const result = await submitBoardHint(chrome.runtime, request.threadId, submittedDraft.trim(), request.controller.signal)
    if (pending.current !== request) return
    setHintReceipt({ request, result, submittedDraft, revision })
  }

  useEffect(() => {
    setStopPending(false)
    setStopError("")
    return () => { stopping.current = "" }
  }, [threadId, selectionRevision])

  useEffect(() => {
    if (!stopPending) return
    const timer = setTimeout(() => {
      if (!stopping.current) return
      stopping.current = ""
      setStopPending(false)
      setStopError("尚未收到操作回执，请刷新核对。")
      refresh()
    }, 12000)
    return () => clearTimeout(timer)
  }, [stopPending, refresh])

  const boardAction = (release: boolean) => {
    if (stopping.current || !current || !(release ? current.releaseKey : current.stopRevision) || owner.current.threadId !== threadId ||
        owner.current.selectionRevision !== selectionRevision || hintWaiting) return
    if (!window.confirm(release ? "交还编辑权后，下一个补充任务信息的已连接侧栏可以接手。确认交还？" : "停止这块任务板？已完成的步骤和核对记录会保留，其余步骤标为已取消。停止后不能继续这份计划。")) return
    const id = (release ? "board-release:" : "board-stop:") + crypto.randomUUID()
    stopping.current = id
    setReleasePending(release)
    setStopPending(true)
    setStopError("")
    const fail = () => {
      if (stopping.current !== id) return
      stopping.current = ""
      setStopPending(false)
      setStopError("无法连接工作区，请刷新核对。")
    }
    try {
      chrome.runtime.sendMessage({ id, user_gesture: true, thread_id: threadId, ...(release ?
        { type: "board.release", release_key: current.releaseKey } : { type: "board.stop", expected_revision: current.stopRevision }) }, ack => {
        if (chrome.runtime.lastError || ack?.ok === false) fail()
      })
    } catch { fail() }
  }

  if (!threadId) {
    return <div style={s.empty}>选择对话后可查看任务进度</div>
  }

  const tasks = board?.tasks ?? []
  const done = tasks.filter(t => t.done).length
  const closed = board?.status === "completed"
  const open = board?.status === "open"
  const ready = !stopPending && !hintWaiting && !!hint.trim()
  const status = closed ? "已完成" : open ? tasks.length && done === tasks.length ? "待确认结束" : "进行中" : "已停止"
  return (
    <div style={s.wrap}>
      <div style={s.head}>
        <strong style={{ fontSize: 15 }}>任务板</strong>
        {current?.releaseKey && <button type="button" style={s.link} disabled={stopPending || hintWaiting}
          onClick={() => boardAction(true)}>{stopPending && releasePending ? "正在交还…" : "交还编辑权"}</button>}
        {board?.status === "open" && current?.stopRevision &&
          <button type="button" style={s.link} disabled={stopPending || hintWaiting} onClick={() => boardAction(false)}>
            {stopPending && !releasePending ? "正在停止…" : "停止任务板"}
          </button>}
        <button type="button" style={s.link} onClick={refresh}>刷新</button>
      </div>
      {stopError && <div role="alert" style={s.err}>{stopError}</div>}
      {readError && <div role="alert" style={s.err}>{readError}</div>}
      {current?.readOnly && <div style={s.caution}>
        {current.child ? "这是主对话的任务板。请回到主对话补充信息或管理任务。" : "当前只读。请等任务结束，或在原侧栏交还编辑权。"}
        {hint && <div style={s.body}>未提交的草稿 · {hint}</div>}
      </div>}
      {board === undefined ? !readError && <div role="status" style={s.empty}>正在读取任务进度…</div>
        : board === null ? <div style={s.empty}>当前对话还没有任务。在对话中提出目标，确认分工后，就能在这里查看进度和依据。</div>
        : <>
          <div style={s.overview}>
            <div style={s.head}>
              <strong style={{ color: tokens.accentText }}>{status}</strong>
              {!!tasks.length && <span style={{ fontVariantNumeric: "tabular-nums" }}>{done} / {tasks.length} 步</span>}
            </div>
            {board.goal && <div style={{ ...s.body, fontWeight: 550 }}>{board.goal}</div>}
            {!!tasks.length && <div role="progressbar" aria-label="已完成步骤" aria-valuenow={done}
              aria-valuemin={0} aria-valuemax={tasks.length} style={s.track}>
              <div style={{ height: "100%", width: `${100 * done / tasks.length}%`, background: tokens.actionPrimary }} />
            </div>}
            {board.summary && <div style={s.body}>{board.summary}</div>}
          </div>
          {(board.exception || board.risks.length > 0) && <div style={s.caution}>
            {board.exception && <div style={s.body}><strong>无核实依据时的结束理由</strong><br />{board.exception}</div>}
            {!!board.risks.length && <><strong>仍需留意</strong>
              <ul style={{ margin: 0, paddingInlineStart: 16 }}>{board.risks.map((risk, i) => <li key={i}>{risk}</li>)}</ul>
            </>}
          </div>}
          {!!tasks.length && <Section title="执行步骤">
            {tasks.map((t, i) => <div key={t.id} style={s.step}>
              <span aria-hidden="true" style={{ ...s.index, background: t.done ? tokens.navSelected : tokens.bgMuted }}>
                {t.done ? "✓" : i + 1}
              </span>
              <div style={{ flex: 1, minWidth: 0 }}>
                <div style={{ fontSize: 11, color: t.done ? tokens.accentText : tokens.textSecondary }}>{t.label}</div>
                <div style={s.body}>{t.description}</div>
              </div>
            </div>)}
          </Section>}
          {!!board.facts.length && <Section title="核对依据">
            {board.facts.map(f => <div key={f.id} style={s.item}>
              <span style={{ color: ["user_confirmed", "tool_verified"].includes(f.trust) ? tokens.accentText : tokens.warningText, fontWeight: 550 }}>
                {f.trust === "user_confirmed" ? "你已确认" : f.trust === "tool_verified" ? "工具已核实" : "模型提出 · 待核实"}
                {f.used && " · 结束依据"}
              </span>
              <div style={s.body}>{f.claim}</div>
            </div>)}
          </Section>}
          {(open || !!board.hints.length || !!hint) && <Section title="你的补充">
            {board.hints.map(h => <div key={h.id} style={s.item}>{h.text}</div>)}
            {open && !current?.readOnly && <div style={{ display: "flex", gap: 8, marginTop: 8 }}>
              <input aria-label="补充任务信息" style={s.input} placeholder="补充背景、要求或判断" value={hint}
                onKeyDown={e => {
                  if (e.key === "Enter" && !e.nativeEvent.isComposing && ready) {
                    e.preventDefault()
                    void addHint()
                  }
                }}
                onChange={e => {
                  draftRevision.current++
                  draft.current = e.target.value
                  setHint(e.target.value)
                  setHintError("")
                }}
              />
              <button type="button" style={{ ...s.btn, opacity: ready ? 1 : 0.55, cursor: ready ? "pointer" : "default" }}
                disabled={!ready} onClick={addHint}>添加</button>
            </div>}
            {hintWaiting && <div role="status" style={s.empty}>正在保存…</div>}
            {!open && hint && <div style={s.caution}>任务已结束，以下草稿未提交<div style={s.body}>{hint}</div></div>}
            {hintError && <div role="alert" style={s.err}>{hintError}</div>}
          </Section>}
        </>}
    </div>
  )
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section style={{ marginTop: 16 }}>
      <h4 style={{ fontSize: 12, margin: "0 0 4px" }}>{title}</h4>
      {children}
    </section>
  )
}

const s: Record<string, React.CSSProperties> = {
  wrap: { padding: 12, fontSize: 12, color: tokens.text, lineHeight: 1.55, overflowWrap: "anywhere", maxHeight: "min(65vh, 560px)", overflow: "auto" },
  head: { display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 },
  link: { color: tokens.accentText, border: 0, background: "transparent", padding: "5px 8px", fontSize: 12, cursor: "pointer" },
  overview: { marginTop: 8, padding: "10px 12px", borderRadius: 12, background: tokens.accentSoft },
  body: { whiteSpace: "pre-wrap", marginBlock: 3, unicodeBidi: "plaintext" },
  track: { marginTop: 9, background: tokens.bgElevated, borderRadius: 4, height: 4, overflow: "hidden" },
  step: { display: "flex", alignItems: "flex-start", gap: 10, paddingBlock: 6 },
  index: { flexShrink: 0, textAlign: "center", lineHeight: "22px", width: 22, borderRadius: "50%", color: tokens.accentText, fontWeight: 600 },
  item: { paddingBlock: 7, borderBottom: `1px solid ${tokens.border}`, whiteSpace: "pre-wrap", unicodeBidi: "plaintext" },
  caution: { padding: 10, background: tokens.warningSoft, color: tokens.warningText, borderRadius: 10, marginTop: 8 },
  empty: { paddingBlock: 8, color: tokens.textSecondary },
  err: { color: tokens.danger, marginBlock: 6 },
  input: { flex: 1, minWidth: 0, padding: "7px 10px", font: "inherit", borderRadius: 8, background: tokens.bgElevated,
    border: `1px solid ${tokens.borderStrong}`, color: tokens.text },
  btn: { font: "inherit", padding: "6px 12px", border: 0, borderRadius: 8, background: tokens.actionPrimary, color: tokens.actionInk },
}
