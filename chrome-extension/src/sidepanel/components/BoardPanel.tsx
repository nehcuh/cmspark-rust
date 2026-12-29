// ADR-016 Stage 4 — MissionBoard Facts / Intents / Hints list (trust badges)

import { useEffect, useState, useRef } from "react"
import { useAgentStore } from "../store/agentStore"
import { tokens } from "../ui/tokens"
import { submitBoardHint } from "../utils/board-hint-request"

import { useBoardSession } from "../hooks/useBoardSession"
import { BoardHistory } from "./BoardHistory"
import { BriefDelivery } from "./BriefDelivery"
import { MaterialCheckCard, MaterialCheckHelp, openMaterialPanel } from "./MaterialCheckCard"

type HintSubmission = { controller: AbortController; key: string; selectionRevision: number; connectionRevision: number }
type HintReceipt = { request: HintSubmission; result: Awaited<ReturnType<typeof submitBoardHint>>; submittedDraft: string; revision: number }

export function BoardPanel() {
  const { state } = useAgentStore()
  const [drafts, setDrafts] = useState(new Map<string, string>())
  const [hintError, setHintError] = useState("")
  const [hintWaiting, setHintWaiting] = useState(false)
  const [hintReceipt, setHintReceipt] = useState<HintReceipt | null>(null)
  const threadId = state.activeThreadId
  const selectionRevision = state.activeThreadSelectionRevision
  const connected = state.connectionState === "connected"
  // Even a reconnect between renders retires the previous board's controls.
  const connectionRevision = state.codingHistoryConnectionRevision
  const { current, historyRun, readError, actionError, busy, act, refresh, showRun } =
    useBoardSession({ threadId, selectionRevision, connectionRevision, connected })
  const board = current?.board
  // Drafts travel with the task, never with the most recently viewed thread.
  // A terminal task's unsent note stays visible when the user opens its history.
  const run = current?.runId ?? historyRun
  const key = JSON.stringify([threadId, run, run ? null : current?.afterRun])
  const hint = drafts.get(key) ?? ""
  const changeHint = (value: string) => {
    draftRevision.current++
    setDrafts(old => {
      const copy = new Map(old)
      if (value) copy.set(key, value)
      else copy.delete(key)
      return copy
    })
    setHintError("")
  }
  const draftRevision = useRef(0)
  const pending = useRef<HintSubmission | null>(null)
  useEffect(() => {
    setHintError("")
    setHintWaiting(false)
    return () => {
      const request = pending.current
      pending.current = null
      request?.controller.abort()
    }
  }, [key, selectionRevision, connectionRevision, connected])

  useEffect(() => {
    if (!hintReceipt) return
    setHintReceipt(null)
    const { request, result, submittedDraft, revision } = hintReceipt
    if (pending.current !== request) return
    pending.current = null; setHintWaiting(false)
    // Reconcile only after React commits the canonical selection. A Promise
    // continuation can run before queued A→B→A reducer actions render.
    if (request.controller.signal.aborted || key !== request.key || connectionRevision !== request.connectionRevision ||
        selectionRevision !== request.selectionRevision || draftRevision.current !== revision || hint !== submittedDraft) return
    if (result.ok === true) { changeHint(""); refresh() }
    else setHintError(result.error)
  }, [hintReceipt, key, connectionRevision, selectionRevision, refresh, hint])

  async function addHint() {
    if (!current || current.readOnly || busy || board?.status !== "open" || !threadId || !hint.trim() || pending.current) return
    const request = { controller: new AbortController(), key, selectionRevision, connectionRevision }
    const revision = draftRevision.current
    pending.current = request; setHintWaiting(true); setHintError("")
    const result = await submitBoardHint(chrome.runtime, threadId, hint.trim(), request.controller.signal, current)
    if (pending.current !== request) return
    setHintReceipt({ request, result, submittedDraft: hint, revision })
  }

  if (!threadId) {
    return <div style={s.empty}>请先新建或选择一段对话，再打开任务板提交材料或查看进度。</div>
  }
  if (!connected) {
    return <div style={s.empty} role="status">连接已断开。重连后将重新核对任务板。</div>
  }

  const tasks = board?.tasks ?? []
  const done = tasks.filter(t => t.done).length
  const closed = board?.status === "completed"
  const open = board?.status === "open"
  const canGuide = open && !!current && !current.readOnly && !historyRun && !readError
  const disabled = !!busy || hintWaiting
  const ready = !disabled && !!hint.trim()
  const status = closed ? "已完成" : !open ? "已停止" : board?.materialCheck?.status === "stale_input" ? "需重新核对"
    : board?.materialCheck?.status === "records_absent" ? "待补测试记录"
    : board?.materialCheck?.status === "conflict" ? "记录冲突"
    : board?.materialCheck?.status === "version_mismatch" ? "测试版本不匹配"
    : board?.materialCheck?.status === "incomplete" ? "待补通过记录"
    : board?.materialCheck?.status === "unavailable" ? "请刷新核对结果"
    : canGuide && tasks.some(t => t.retryable) ? "有步骤可单独重做"
    : tasks.length && done === tasks.length ? "待确认结束" : "进行中"
  return (
    <div style={s.wrap}>
      <div style={s.head}>
        <strong style={{ fontSize: 15 }}>{historyRun ? "历史任务 · 只读" : "任务板"}</strong>
        {historyRun && <button type="button" style={s.link} onClick={() => showRun()}>返回当前任务</button>}
        {current?.releaseKey && <button type="button" style={s.link} disabled={disabled}
          onClick={() => act("release")}>{busy === "release" ? "正在交还…" : "交还编辑权"}</button>}
        {current?.stopRevision &&
          <button type="button" style={s.link} disabled={disabled} onClick={() => act("stop")}>
            {busy === "stop" ? "正在停止…" : "停止任务板"}
          </button>}
        <button type="button" style={s.link} onClick={refresh}>刷新</button>
      </div>
      {actionError && <div role="alert" style={s.err}>{actionError}</div>}
      {readError && <div role="alert" style={s.err}>{readError}</div>}
      {current && !current.child && !historyRun && (state.nativeChat || state.nativeCruise || state.nativeDocuments) &&
        <BriefDelivery key={JSON.stringify([threadId, selectionRevision, connectionRevision])}
          thread={threadId} readOnly={current.readOnly || disabled || !!readError} />}
      {current && !historyRun && <BoardHistory items={current.history} disabled={disabled} view={showRun} />}
      {current?.readOnly && !historyRun && <div style={s.caution}>
        {current.child ? "这是主对话的任务板。请回到主对话补充信息或管理任务。" : "当前只读。请等任务结束，或在原侧栏交还编辑权。"}
        {hint && <div style={s.body}>未提交的草稿 · {hint}</div>}
      </div>}
      {board === undefined ? !readError && <div role="status" style={s.empty}>正在读取任务进度…</div>
        : board === null ? <div style={s.empty}>
          {current?.history.length ? <div role="status">
            上一项任务已存入历史。请在本对话输入新目标，需要的材料请重新选择。
            {state.nativeDocuments && !current.readOnly &&
              <button type="button" style={s.link} onClick={() => openMaterialPanel("knowledge")}>选择资料</button>}
          </div> : "对话中还没有分派的任务。在对话中提出目标并确认分工后，可在这里查看进度和依据。"}
          {state.nativeDocuments && !current?.readOnly && <MaterialCheckHelp />}
        </div>
        : <>
          <div style={s.overview}>
            <div style={s.head}>
              <strong style={{ color: tokens.accentText }}>{status}</strong>
              {!!tasks.length && <span style={{ fontVariantNumeric: "tabular-nums" }}>{done} / {tasks.length} 步</span>}
            </div>
            {board.goal && <div style={{ ...s.body, fontWeight: 550 }}>{board.goal}</div>}
            {canGuide && tasks.some(t => t.ready) && <div style={s.body}>
              {state.nativeCruise?.confirm_each_v1 && !state.nativeCruise.tools_enabled && <div>
                {state.nativeCruise.pending_each || state.nativeCruise.pending
                  ? "工具尚未开启，请先在桌面核对申请。"
                  : "请先点输入框旁的「工具未开启」，选择「每次确认」，在桌面批准后再发送。"}
              </div>}
              在对话中告诉助手先做哪一步。每次分派前都需要你确认。请核对步骤、材料和工具权限。
            </div>}
            {!!tasks.length && <div role="progressbar" aria-label="已完成步骤" aria-valuenow={done}
              aria-valuemin={0} aria-valuemax={tasks.length} style={s.track}>
              <div style={{ height: "100%", width: `${100 * done / tasks.length}%`, background: tokens.actionPrimary }} />
            </div>}
            {board.summary && board.materialCheck?.status !== "stale_input" && <div style={s.body}>{board.summary}</div>}
          </div>
          {current?.nextRevision && <div style={s.empty}>
            <div>本次记录会保留在历史中。新任务需重新选择材料、工具和标签页，操作单独审批。</div>
            <button type="button" style={{ ...s.btn, marginTop: 6, cursor: disabled ? "default" : "pointer" }}
              disabled={disabled} onClick={() => act("next")}>{busy === "next" ? "正在切换…" : "开始下一项任务"}</button>
          </div>}
          {board.materialCheck && !readError && <MaterialCheckCard check={board.materialCheck}
            archived={!!historyRun} docs={state.knowledgeDocs}
            readOnly={!open || current?.readOnly} />}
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
                {canGuide && t.retryable && <div style={s.body}>
                  可在原对话发送「只重做第 {i + 1} 步，保留其他结果」。请核对审批中的目标与本步一致，确认后才会重做。
                </div>}
              </div>
            </div>)}
          </Section>}
          {!!current?.reports.length && <Section title="子任务交付记录">
            {current.reports.map((report, index) => <div key={report.id ?? index} style={s.item}>
              <bdi>{report.label}</bdi> · {report.outcome}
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
                onChange={e => changeHint(e.target.value)}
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
  wrap: { padding: 12, minWidth: 0, fontSize: 12, color: tokens.text, lineHeight: 1.55, overflowWrap: "anywhere", maxHeight: "min(65vh, 560px)", overflow: "auto" },
  head: { display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: 8 },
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
