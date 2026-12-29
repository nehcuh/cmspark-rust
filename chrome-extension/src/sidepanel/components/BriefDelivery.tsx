import { useEffect, useRef, useState, type CSSProperties } from "react"
import { useBriefDelivery } from "../hooks/useBriefDelivery"
import { blank, characters, formatBrief, methods, phases, unresolved, verdict, type Brief, type Material, type Run } from "../utils/brief-delivery"
import { tokens } from "../ui/tokens"
import { useContextPanelHostOptional } from "./ContextPanelHost"

type Session = ReturnType<typeof useBriefDelivery>

export function BriefDelivery({ thread, readOnly }: { thread: string; readOnly: boolean }) {
  const session = useBriefDelivery(thread)
  const { expanded, toggle, run, preview, draft, busy, error, uncertain, send } = session
  const host = useContextPanelHostOptional()
  const dirty = !run && session.edited && !!(draft.goal || draft.docs.some(doc => Object.values(doc).some(Boolean)))
  const heading = useRef<HTMLButtonElement>(null)
  // A four-source form is several screens tall. Return to its start only
  // when the user changes steps, never while they're reading a live result.
  useEffect(() => {
    if (expanded) heading.current?.scrollIntoView({ block: "start" })
  }, [expanded, preview?.token, run?.run_id, error])
  useEffect(() => {
    if (!dirty) return
    return host?.registerBeforeClose(async () => window.confirm("材料草稿还未提交。放弃草稿并离开任务板？"))
  }, [dirty, host?.registerBeforeClose])

  return <section style={s.wrap} aria-label="按材料交付">
    <button type="button" ref={heading} data-testid="brief-open" aria-expanded={expanded} style={s.heading} onClick={toggle}>
      <strong>按材料交付</strong>
      <span>{expanded ? "收起" : run?.running ? "查看进度" : dirty ? "继续编辑" : "展开"}</span>
    </button>
    {expanded && <>
      {uncertain && <button type="button" style={s.button} disabled={!!busy} onClick={() => void send("status")}>刷新交付状态</button>}
      {run === undefined && !uncertain && <div role="status">正在读取交付记录…</div>}
      {error && <div style={s.error} data-testid="brief-error" role="alert">{error}</div>}
      {run ? <Results key={run.run_id} session={session} run={run} disabled={!!busy || uncertain || readOnly} />
        : run === null && !readOnly && <fieldset disabled={!!busy || uncertain} style={s.fields}>
          {preview ? <Review {...session} /> : <Editor {...session} />}
        </fieldset>}
      {run === null && readOnly && <div>请在可编辑的对话侧栏中提交材料。</div>}
    </>}
  </section>
}

function Editor({ draft, edit, busy, send }: Session) {
  const addTitle = useRef<HTMLInputElement>(null)
  const previousLength = useRef(draft.docs.length)
  useEffect(() => {
    if (draft.docs.length > previousLength.current) addTitle.current?.focus()
    previousLength.current = draft.docs.length
  }, [draft.docs.length])
  function patch(index: number, change: Partial<Material>) {
    edit({ ...draft, docs: draft.docs.map((d, i) => i === index ? { ...d, ...change } : d) })
  }
  const total = draft.docs.reduce((n, d) => n + characters(d.text), 0)
  return <>
    <p style={s.note}>粘贴 1–4 份文字，逐份交付带原文依据的结果。无需开启网页工具。请勿填写密码或密钥。</p>
    <label>共同要求
      <textarea data-testid="brief-goal" style={s.input} rows={2} value={draft.goal}
        placeholder="例如，逐份列出决定、负责人和期限" onChange={e => edit({ ...draft, goal: e.target.value })} />
    </label>
    {draft.docs.map((doc, i) => <fieldset key={i} style={s.card}>
      <legend style={{ fontWeight: 600 }}>材料 {i + 1}</legend>
      <label>标题
        <input ref={i === draft.docs.length - 1 ? addTitle : null} data-testid={"brief-title-" + i} style={s.input} value={doc.title}
          placeholder="如项目周会" onChange={e => patch(i, { title: e.target.value })} />
      </label>
      <label>正文 <span style={s.muted}>{characters(doc.text)} / 6,000</span>
        <textarea data-testid={"brief-text-" + i} style={s.input} rows={3} value={doc.text}
          placeholder="粘贴原文" onChange={e => patch(i, { text: e.target.value })} />
      </label>
      <label>本份问题（选填）
        <input data-testid={"brief-question-" + i} style={s.input} value={doc.question}
          onChange={e => patch(i, { question: e.target.value })} />
      </label>
      <label>待核说法（选填）
        <textarea data-testid={"brief-claim-" + i} style={s.input} rows={2} value={doc.claim}
          placeholder="填入后会另查支持依据和反证" onChange={e => patch(i, { claim: e.target.value })} />
      </label>
      {draft.docs.length > 1 && <button style={s.link} type="button" data-testid={"brief-remove-" + i}
        onClick={() => edit({ ...draft, docs: draft.docs.filter((_, j) => i !== j) })}>移除材料 {i + 1}</button>}
    </fieldset>)}
    <div style={s.row}>
      {draft.docs.length < 4 && <button style={s.button} type="button" data-testid="brief-add"
        onClick={() => edit({ ...draft, docs: [...draft.docs, blank()] })}>＋ 添加材料</button>}
      <span style={s.muted}>正文共 {total} / 18,000 字</span>
    </div>
    <label>阅读方式
      <select data-testid="brief-mode" style={s.input} value={draft.mode}
        onChange={e => edit({ ...draft, mode: e.target.value as Brief["mode"] })}>
        {Object.entries(methods).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
      </select>
    </label>
    <div style={s.muted}>{draft.docs.length === 1 ? "仅一份材料时，单助手即可处理。"
      : draft.mode === "direct" ? "单助手可同时看到所有材料。各份互相独立时，也可选择分开阅读。"
      : "每份只收到共同要求和本份内容。结果按输入顺序合并。并行速度取决于本机服务。"}</div>
    <label>核查方式
      <select data-testid="brief-review" style={s.input} value={draft.review}
        onChange={e => edit({ ...draft, review: e.target.value as Brief["review"] })}>
        <option value="independent">独立核查 · 不看初答</option>
        <option value="self">自查 · 参考初答</option>
      </select>
    </label>
    <div style={s.muted}>只核查已填写的说法。第一轮作答看不到该字段。</div>
    <button type="button" style={s.primary} data-testid="brief-preview" onClick={() => void send("preview")}>
      {busy ? "正在核对…" : "预览分工和发送范围"}
    </button>
  </>
}

function Review({ preview, draft, edit, busy, send }: Session) {
  if (!preview) return null
  return <>
    <div style={s.note}>本次仅使用下列文字，交给本机连接 <bdi>{preview.receiver}</bdi>。本机服务仍可能转发。材料和结果保存在此对话任务板，直到清空或删除对话。</div>
    <div><strong>{methods[draft.mode]} · 最多 {preview.calls} 次请求</strong></div>
    <div style={s.body}>{draft.goal}</div>
    {preview.tasks.map((task, i) => <div style={s.card} key={i}>
      <strong>{i + 1}. <bdi>{task.title}</bdi></strong>
      <div>{task.capability}</div>
      <div style={s.muted}>{task.criteria}</div>
      <Source doc={draft.docs[i]} />
    </div>)}
    {draft.docs.some(d => d.claim.trim()) && <div style={s.note}>仅核查填写了待核说法的材料。待核说法只在核查时发出。
      {draft.review === "independent" ? "独立核查不接收初答。" : "自查会收到初答。"}
    </div>}
    <div style={s.row}>
      <button type="button" style={s.button} data-testid="brief-edit" onClick={() => edit(draft)}>返回修改</button>
      <button type="button" style={s.primary} data-testid="brief-start" onClick={() => void send("start")}>
        {busy ? "正在提交…" : "确认并开始"}
      </button>
    </div>
  </>
}

function Source({ doc }: { doc: Material }) {
  return <details>
    <summary style={s.link}>查看原材料（{characters(doc.text)} 字）</summary>
    {doc.question && <div style={s.body}>问题 · {doc.question}</div>}
    {doc.claim && <div style={s.body}>待核说法 · {doc.claim}</div>}
    <div style={s.body}>{doc.text}</div>
  </details>
}

export function Results({ session, run, disabled }: { session: Pick<Session, "send">; run: Run; disabled: boolean }) {
  const [confirm, setConfirm] = useState(false)
  const [copy, setCopy] = useState<{ value: string; manual: boolean }>()
  const { send } = session
  const { brief, items, running } = run
  const pending = items.filter(unresolved)
  const done = items.filter(item => item.status === "done").length
  const output = formatBrief(run)
  async function copyAnswer() {
    try {
      await navigator.clipboard.writeText(output)
      setCopy({ value: output, manual: false })
    } catch { setCopy({ value: output, manual: true }) }
  }
  return <div data-testid="brief-state" data-running={running} data-run-id={run.run_id}>
    <div style={s.note}>{methods[brief.mode]} · <bdi>{run.receiver}</bdi>
      <div style={s.body}>{brief.goal}</div>
    </div>
    <div style={s.row}>
      <strong role="status">{running ? "交付中" : done === items.length ? "全部交付" : "部分未完成"} · {done}/{items.length} 份</strong>
      {running && <button style={s.button} type="button" disabled={disabled} data-testid="brief-stop"
        onClick={() => void send("stop")}>停止全部</button>}
    </div>
    {items.map((item, i) => {
      const doc = brief.docs[i]
      const allowStop = running && brief.mode !== "direct" && !unresolved(item) && item.status !== "done"
      return <div data-testid={"brief-item-" + i} key={i} data-status={item.status} style={s.card}>
        <div style={s.row}>
          <strong>{i + 1}. <bdi>{doc.title}</bdi></strong>
          <span>{phases[item.status]}</span>
          {allowStop && <button type="button" disabled={disabled} style={s.link} data-testid={"brief-stop-" + i}
            onClick={() => void send("stop", i)}>停止这份</button>}
        </div>
        {item.error && <div style={s.error}>{item.error}</div>}
        {item.answer && <>
          <div style={s.body} data-testid={"brief-answer-" + i}>{item.answer.answer}</div>
          {item.answer.quote && <blockquote style={s.quote} data-testid={"brief-answer-quote-" + i}>{item.answer.quote}</blockquote>}
        </>}
        {doc.claim && <div style={s.body}>待核说法 · {doc.claim}</div>}
        {item.check && <>
          <strong data-testid={"brief-verdict-" + i} data-verdict={item.check.verdict}
            style={{ color: item.check.verdict === "supports" ? tokens.text : tokens.warningText }}>
            {brief.review === "self" ? "自查" : "独立核查"} · {verdict[item.check.verdict]}
          </strong>
          <div style={s.body} data-testid={"brief-reason-" + i}>{item.check.reason}</div>
          {item.check.quote && <blockquote style={s.quote} data-testid={"brief-check-quote-" + i}>{item.check.quote}</blockquote>}
        </>}
        <Source doc={doc} />
      </div>
    })}
    <div style={s.muted}>引文仅用于回查。请核对关键结论及适用条件。</div>
    {!running && !!pending.length && <div style={s.note}>仅向 <bdi>{run.receiver}</bdi> 重发上方未完成的材料与要求。有初答的仅补核查。
      <button style={s.primary} type="button" disabled={disabled} data-testid="brief-retry"
        onClick={() => void send("retry")}>确认补做 {pending.length} 份</button>
    </div>}
    <div style={s.row}>
      {items.some(item => item.answer) && <button style={s.button} type="button" data-testid="brief-copy"
        onClick={copyAnswer}>{done === items.length ? "复制合并稿" : "复制已有结果"}</button>}
      {!running && !confirm && <button type="button" style={s.link} data-testid="brief-clear" disabled={disabled}
        onClick={() => setConfirm(true)}>清空交付</button>}
    </div>
    {copy?.value === output && <div role="status">{copy.manual ? <>
      未能写入剪贴板，请在下方手动复制。
      <textarea readOnly style={s.input} aria-label="待复制的合并稿" onFocus={e => e.target.select()} rows={5} value={output} />
    </> : "已复制"}</div>}
    {!running && confirm && <div style={s.note}>清除此对话中的本次交付和材料？无法撤销。保留当前表单文字，方便修改后再次提交。
      <div style={s.row}>
        <button type="button" style={s.button} onClick={() => setConfirm(false)}>取消</button>
        <button type="button" style={{ ...s.button, color: tokens.danger }} data-testid="brief-confirm-clear" disabled={disabled}
          onClick={() => void send("clear")}>确认清空</button>
      </div>
    </div>}
  </div>
}

const s: Record<string, CSSProperties> = {
  wrap: { marginBlock: 6, overflowWrap: "anywhere" },
  heading: { display: "flex", justifyContent: "space-between", width: "100%", cursor: "pointer", font: "inherit",
    color: tokens.accentText, background: tokens.accentSoft, border: 0, borderRadius: 8, padding: "9px 10px" },
  fields: { border: 0, padding: 0, margin: 0, minWidth: 0 },
  row: { display: "flex", flexWrap: "wrap", alignItems: "center", gap: 6, justifyContent: "space-between", marginBlock: 8 },
  note: { marginBlock: 8, color: tokens.textSecondary },
  muted: { color: tokens.textSecondary, marginBottom: 6 },
  card: { margin: "9px 0", borderRadius: 10, border: "1px solid " + tokens.border, padding: 9, minWidth: 0 },
  input: { boxSizing: "border-box", display: "block", width: "100%", minWidth: 0, font: "inherit", background: tokens.bgElevated,
    border: "1px solid " + tokens.borderStrong, borderRadius: 6, color: tokens.text, padding: "6px 8px", resize: "vertical", marginBlock: "3px 7px" },
  primary: { cursor: "pointer", background: tokens.actionPrimary, border: 0, borderRadius: 8, padding: "8px 12px",
    color: tokens.actionInk, font: "inherit" },
  button: { cursor: "pointer", color: tokens.text, background: tokens.bgElevated, border: "1px solid " + tokens.borderStrong,
    padding: "6px 9px", borderRadius: 8, font: "inherit" },
  link: { cursor: "pointer", color: tokens.accentText, border: 0, padding: "5px 0", background: "transparent", font: "inherit" },
  body: { whiteSpace: "pre-wrap", unicodeBidi: "plaintext", marginBlock: 4 },
  quote: { borderInlineStart: "2px solid " + tokens.borderStrong, paddingInlineStart: 7, margin: "5px 0", color: tokens.textSecondary,
    whiteSpace: "pre-wrap", unicodeBidi: "plaintext" },
  error: { color: tokens.danger, marginBlock: 5 },
}
