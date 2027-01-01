import { useEffect, useRef, useState, type CSSProperties } from "react"
import { timeNotices } from "../utils/brief-time"
import { BriefComparison } from "./BriefComparison"
import { useBriefDelivery } from "../hooks/useBriefDelivery"
import {
  auditMode, auditScope, blank, canRevise, changeReadingMode, characters, expectedDispatch, flagged, formatBrief, methods, phases, selectedDispatch, splitCalls, splitCandidates, unresolved, validateRevision, verdict,
  type AnswerWindow, type Attempt, type Brief, type Dispatch, type Finding, type Item, type Material, type Revision, type Run,
} from "../utils/brief-delivery"
import { tokens } from "../ui/tokens"
import { useContextPanelHostOptional } from "./ContextPanelHost"

type Session = ReturnType<typeof useBriefDelivery>

export function BriefDelivery({ thread, readOnly }: { thread: string; readOnly: boolean }) {
  const session = useBriefDelivery(thread)
  const { expanded, toggle, run, preview, draft, busy, error, uncertain, send } = session
  const host = useContextPanelHostOptional()
  const dirty = !!session.revision || (!run && session.edited && !!(draft.goal || draft.docs.some(doc => Object.values(doc).some(Boolean))))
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
    <button type="button" ref={heading} data-testid="brief-open" disabled={!!busy} aria-expanded={expanded} style={s.heading} onClick={toggle}>
      <strong>按材料交付</strong>
      <span>{expanded ? "收起" : run?.running ? "查看进度" : dirty ? "继续编辑" : "展开"}</span>
    </button>
    {expanded && <>
      {uncertain && <button type="button" style={s.button} disabled={!!busy} onClick={() => void send("status")}>刷新交付状态</button>}
      {run === undefined && !uncertain && <div role="status">正在读取交付记录…</div>}
      {error && <div style={s.error} data-testid="brief-error" role="alert">{error}</div>}
      {run ? !uncertain && <Results key={run.run_id} session={session} run={run} disabled={!!busy || readOnly} />
        : run === null && !readOnly && <fieldset disabled={!!busy || uncertain} style={s.fields}>
          {preview ? <Review {...session} /> : <Editor {...session} />}
        </fieldset>}
      {run === null && readOnly && <div>请在可编辑的对话侧栏中提交材料。</div>}
    </>}
  </section>
}

function Editor({ draft, edit, busy, send, models }: Session) {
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
  const targeted = draft.docs.some(d => d.claim.trim())
  const conflict = targeted && auditMode(draft.review)
  const missingModel = draft.docs.some(d => d.model && !models.includes(d.model))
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
        onChange={e => edit(changeReadingMode(draft, e.target.value as Brief["mode"]))}>
        {Object.entries(methods).map(([id, name]) => <option key={id} value={id}>{name}</option>)}
      </select>
    </label>
    <div style={s.muted}>{draft.docs.length === 1 ? "仅一份材料时，单助手即可处理。"
      : draft.mode === "direct" ? "单助手可同时看到所有材料。各份互相独立时，也可选择分开阅读。"
      : "每份只收到共同要求和本份内容。结果按输入顺序合并。并行速度取决于本机服务。"}</div>
    {draft.mode !== "direct" && (models.length || missingModel ? <fieldset style={s.card}>
      <legend>每份使用的模型</legend>
      <div style={s.muted}>简单材料可选同一本机连接的轻量模型，费用以服务方为准。本份的作答、核查和补做都用所选型号，不影响对话设置。</div>
      {draft.docs.map((doc, i) => <label key={i}>
        第 {i + 1} 份 <bdi>{doc.title}</bdi>
        <select data-testid={"brief-model-" + i} style={s.input} value={doc.model ?? ""}
          onChange={e => patch(i, { model: e.target.value || undefined })}>
          <option value="">使用桌面当前模型</option>
          {doc.model && !models.includes(doc.model) && <option disabled value={doc.model}>{doc.model}（已不可用）</option>}
          {models.map(model => <option key={model} value={model}>{model}</option>)}
        </select>
      </label>)}
      {missingModel && <div role="alert" style={s.error}>请重新选择不可用的型号。</div>}
      {draft.docs.some(d => d.model) && <div style={s.muted}>切回一起阅读将取消分件选择。</div>}
    </fieldset> : <div style={s.muted}>如需指定轻量模型，请在「设置 → 文本模型配置」保存同一本机地址的其他型号，然后收起并重新展开交付。</div>)}
    <label>核查方式
      <select data-testid="brief-review" style={s.input} value={draft.review}
        onChange={e => edit({ ...draft, review: e.target.value as Brief["review"] })}>
        <option value="independent">指定说法 · 独立核查</option>
        <option value="self">指定说法 · 参考初答</option>
        <option value="audit">逐项核查初答 · 先独立取证</option>
        <option value="audit_self">逐项核查初答 · 直接自查</option>
      </select>
    </label>
    {auditMode(draft.review) ? <AuditScope review={draft.review} /> : <div style={s.muted}>
      {targeted ? "只核查已填写的说法。第一轮作答看不到该字段。"
        : "未填写待核说法，本次只作答。也可选逐项核查初答，无需手填说法。"}
    </div>}
    {conflict && <div role="alert" style={s.error}>
      已保留待核说法。请切换为核查指定说法，或自行移除后核查初答。
      <button type="button" style={s.link} onClick={() => edit({ ...draft, review: "independent" })}>切换到核查指定说法</button>
    </div>}
    <button type="button" disabled={conflict || missingModel} style={s.primary} data-testid="brief-preview" onClick={() => void send("preview")}>
      {busy ? "正在核对…" : "预览分工和发送范围"}
    </button>
  </>
}

function Capacity({ rows }: { rows?: AnswerWindow[] }) {
  if (!rows?.length) return null
  return <details style={s.muted} data-testid="brief-capacity">
    <summary style={s.link}>初答预计需要的上下文</summary>
    {rows.map(row => <div key={row.ids.join(",")}>
      第 {row.ids.map(i => i + 1).join("、")} 份约需 {row.input + row.output + row.reserve} token
      （输入约 {row.input}，输出上限 {row.output}，另留 {row.reserve} 余量）
    </div>)}
    输入包括说明和片段编号。模型的分词和实际窗口未知，后续核查另计。若空间不足，可缩小范围或将独立材料分开阅读。
  </details>
}

function Review({ preview, draft, busy, send }: Session) {
  if (!preview) return null
  return <>
    <strong>{methods[draft.mode]}</strong>
    <DispatchPlan action="start" receiver={preview.receiver} brief={draft} dispatch={preview.dispatch} />
    <Capacity rows={preview.windows} />
    <div style={s.muted}>材料和结果保存在此对话任务板，直到清空或删除对话。</div>
    <div style={s.body}>{draft.goal}</div>
    {preview.tasks.map((task, i) => <div style={s.card} key={i}>
      <strong>{i + 1}. <bdi>{task.title}</bdi></strong>
      <div>{task.capability}</div>
      <div style={s.muted}>{task.criteria}</div>
      <Source doc={draft.docs[i]} />
    </div>)}
    <div style={s.row}>
      <button type="button" style={s.button} data-testid="brief-edit" onClick={() => void send("cancel")}>返回修改</button>
      <button type="button" style={s.primary} data-testid="brief-start" onClick={() => void send("start")}>
        {busy ? "正在提交…" : "确认并开始"}
      </button>
    </div>
  </>
}

function AuditScope({ review }: Pick<Brief, "review">) {
  return <div style={s.note}>
    {review === "audit"
      ? "每份另发两次。先按共同要求和本份问题从原文独立取证，不看初答。再对照本份原文、摘录和初答，逐项寻找反证。"
      : "每份另发一次。直接对照本份原文和初答，逐项自查。"}
    核查会标出疑点，保留原答，不自动改写。
  </div>
}

const actions = { start: "首次交付", retry: "按原方式补做", split: "逐件补做", replace: "更换正文并重做", relink: "只更新出处", withdraw: "撤回材料" }
const outcomes = { pending: "处理中", returned: "收到可用结果", invalid: "结果不完整", unknown: "送达未知" }
const steps = { answer: "作答", check: "核查说法", evidence: "独立取证", audit: "核查初答" }

// The host label ends with the origin of the one shared local connection.
// A selected model replaces only the quoted model name, never that origin.
function recipient(receiver: string, model?: string) {
  if (!model) return receiver
  const start = receiver.lastIndexOf(" · ")
  return JSON.stringify(model) + (start < 0 ? "" : receiver.slice(start))
}

function RequestRow({ brief, call, versions, receiver }: {
  brief: Brief; call: Dispatch | Attempt["calls"][number]; versions?: number[]; receiver?: string
}) {
  const outcome = "outcome" in call ? call.outcome : undefined
  return <div data-testid={outcome ? "brief-history-call" : "brief-dispatch-call"}
    data-step={call.step} data-ids={call.ids.join(",")} data-outcome={outcome} style={s.request}>
    <span style={s.muted}>{call.ids.length > 1 && "合并"}{steps[call.step]}</span>{" "}
    {call.ids.map((i, j) => <span key={i}>{j > 0 && "、"}第 {i + 1} 份 <bdi>{brief.docs[i].title || "（已撤回）"}</bdi>
      {versions && " · 第 " + versions[i] + " 版"}</span>)}
    {outcome && <span style={{ color: outcome === "unknown" || outcome === "invalid" ? tokens.warningText : tokens.textSecondary }}>
      {" · "}{outcomes[outcome]}
    </span>}
    {receiver && <div style={s.muted}>接收方 <bdi>{recipient(receiver, call.model)}</bdi></div>}
  </div>
}

export function DispatchPlan({ action, receiver, brief, dispatch, items, indices }: {
  action: "start" | "retry" | "split" | "replace"; receiver: string; brief: Brief; dispatch?: Dispatch[]; items?: Item[]; indices?: number[]
}) {
  const calls = dispatch ?? expectedDispatch(brief, items, indices)
  const perItem = calls.some(c => c.model)
  const has = (step: Dispatch["step"]) => calls.some(c => c.step === step)
  const testId = { start: "brief-dispatch", retry: "brief-retry-plan", split: "brief-split-plan", replace: "brief-replace-plan" }[action]
  return <div data-testid={testId} style={s.card}>
    {perItem ? <div>每步的接收方列在下方。本机服务仍可能转发。</div>
      : (!indices || dispatch) && <div>发送至本机连接 <bdi>{receiver}</bdi>，服务仍可能转发。</div>}
    {!indices && <strong>{actions[action]} · 最多 {calls.length} 次请求</strong>}
    {!dispatch && <div style={{ color: tokens.warningText }}>桌面端未提供发送清单。以下按材料和任务估算。</div>}
    <div style={s.note}>{(action === "retry" || action === "split") && "已发过的材料会再次发送。"}每一步都发送所列材料的标题和完整正文。
      {has("answer") && (has("evidence") ? "作答和取证时附上共同要求和本份问题。" : "作答时附上共同要求和本份问题。")}
      {!has("answer") && has("evidence") && "取证时附上共同要求和本份问题。"}
      {has("evidence") && "独立取证不含初答。"}
      {has("audit") && (brief.review === "audit"
        ? "核查时附上本份问题、初答中的说法和已有的摘录位置。" : "自查时附上本份问题和初答中的说法。")}
      {has("check") && <>核查说法时附上待核说法，不发本份问题和共同要求。{brief.review === "independent" ? "独立核查不接收初答。" : "自查会收到初答。"}</>}
      {!has("audit") && !has("check") && "本次只作答。"}
    </div>
    {calls.map((call, i) => <RequestRow key={i} brief={brief} call={call} receiver={perItem ? receiver : undefined} />)}
    {action === "retry" && <div style={s.note}>保留已有初答和摘录，只补未完成步骤。已交付的材料不再发送。</div>}
    {indices && <>
      <div style={s.note}>每份单独阅读，多份并行。未选和已有初答的材料保留，不再发送。</div>
      <strong role="status">已选 {indices.length} 份 · 最多 {calls.length} 次请求</strong>
    </>}
  </div>
}

function RequestHistory({ run }: { run: Run }) {
  const { history, earlier, receiver, brief } = run
  if (!history?.length) return <div style={s.muted}>
    {history ? "这次交付没有可核对的请求记录。" : "桌面端未提供请求记录。"}
  </div>
  const total = history.reduce((sum, attempt) => sum + attempt.calls.length, 0)
  const perItem = history.some(a => a.calls.some(c => c.model))
  return <details data-testid="brief-history">
    <summary style={s.link}>桌面记录 · 最近 {history.length} 次尝试 · {total} 次请求</summary>
    <div style={s.note}>{!perItem && <>本机连接 <bdi>{receiver}</bdi>。</>}请求按桌面端发起次数统计，无法据此确认模型收到或结论正确。
      {earlier && "更早的请求记录不可用。"}
    </div>
    {history.map(({ action, calls, host_version, versions, index }, i) => <div key={i} style={s.card} data-action={action}>
      <strong>{actions[action]} · {calls.length} 次请求</strong>
      {index !== undefined && versions && <div>第 {index + 1} 份 · 第 {versions[index] - 1} 版 → 第 {versions[index]} 版</div>}
      <span style={s.muted}>{host_version ? " · 桌面 " + host_version : " · 桌面版本未知"}</span>
      {calls.map((call, j) => <RequestRow key={j} brief={brief} call={call} versions={versions} receiver={perItem ? receiver : undefined} />)}
    </div>)}
  </details>
}

function Excerpts({ id, quote }: { id: string; quote: string }) {
  return quote ? <div data-testid={id}>{quote.split("\n").map((line, i) =>
    <blockquote key={i} style={s.quote}>{line}</blockquote>)}</div> : null
}

function AuditDetails({ item, index }: { item: Item; index: number }) {
  const { audit, evidence } = item
  const finding = (row: Finding, j: number) => {
    const id = index + "-" + j
    return <div key={j} data-testid={"brief-finding-" + id} data-verdict={row.verdict} style={s.finding}>
      <strong style={{ color: row.verdict === "supports" ? tokens.text : tokens.warningText }}>
        第 {j + 1} 项 · {verdict[row.verdict]}
      </strong>
      <div style={s.body} data-testid={"brief-claim-text-" + id}>{row.claim}</div>
      <div style={s.body} data-testid={"brief-why-" + id}>{row.reason}</div>
      <Excerpts id={"brief-proof-" + id} quote={row.quote} />
    </div>
  }
  const supported = audit?.filter(row => row.verdict === "supports").length ?? 0
  return <div data-testid={"brief-audit-" + index}>
    {audit?.map((row, j) => row.verdict !== "supports" && finding(row, j))}
    {!!supported && <details data-testid={"brief-supported-" + index}>
      <summary style={s.link}>查看有依据的 {supported} 项</summary>
      {audit?.map((row, j) => row.verdict === "supports" && finding(row, j))}
    </details>}
    {evidence != null && <details data-testid={"brief-evidence-" + index}>
      <summary style={s.link}>查看核查前的独立摘录（{evidence.length}）</summary>
      <div style={s.muted}>{evidence.length ? "提取这些原文时，核查助手未看到初答。" : "独立取证时未找到可用摘录。"}</div>
      {evidence.map((quote, n) => <blockquote key={n} style={s.quote}>{quote}</blockquote>)}
    </details>}
  </div>
}

function Source({ doc }: { doc: Material }) {
  return <details>
    <summary style={s.link}>查看原材料（{characters(doc.text)} 字）</summary>
    {doc.question && <div style={s.body}>问题 · {doc.question}</div>}
    {doc.claim && <div style={s.body}>待核说法 · {doc.claim}</div>}
    <div style={s.body}>{doc.text}</div>
  </details>
}

export function SplitPreview({ run, indices, select, cancel, confirm }: {
  run: Run; indices: number[]; select: (indices: number[]) => void; cancel: () => void; confirm: () => void
}) {
  const { goal, docs } = run.brief
  const candidates = splitCandidates(run)
  const calls = splitCalls(run, indices)
  const heading = useRef<HTMLDivElement>(null)
  useEffect(() => { heading.current?.focus() }, [])
  return <div data-testid="brief-split-preview" style={s.card}>
    <div style={s.row} ref={heading} tabIndex={-1}>
      <strong>逐件补做 · 选择缺答</strong>
      <button type="button" style={s.link} data-testid="brief-split-cancel" onClick={cancel}>取消</button>
    </div>
    {!run.split_plan && <div>发送至本机连接 <bdi>{run.receiver}</bdi>，服务仍可能转发。</div>}
    <div style={s.note}>只发勾选的材料。</div>
    <strong>共同要求</strong>
    <div style={s.body}>{goal}</div>
    {candidates.map(i => {
      const doc = docs[i]
      const checked = indices.includes(i)
      return <div key={i} style={s.finding}>
        <label style={{ cursor: "pointer" }}>
          <input type="checkbox" data-testid={"brief-split-select-" + i} checked={checked}
            onChange={() => select(candidates.filter(j => j === i ? !checked : indices.includes(j)))} />
          <strong>{i + 1}. <bdi>{doc.title}</bdi></strong>
        </label>
        {checked && <>
          {doc.question && <div style={s.body}>问题 · {doc.question}</div>}
          {doc.claim.trim() && <div style={s.body}>待核说法 · {doc.claim}</div>}
          <details>
            <summary style={s.link}>查看原文（{characters(doc.text)} 字）</summary>
            <div style={s.body}>{doc.text}</div>
          </details>
        </>}
      </div>
    })}
    {!!calls && <DispatchPlan action="split" receiver={run.receiver} brief={run.brief} items={run.items}
      dispatch={run.split_plan && selectedDispatch(run, indices)} indices={indices} />}
    <div style={s.row}>
      {!calls && <strong role="status">请至少选择一份</strong>}
      <button type="button" style={s.primary} data-testid="brief-split-confirm" disabled={!calls} onClick={confirm}>确认逐件补做</button>
    </div>
  </div>
}

function QuestionSources({ answer, index, text }: { text: string; answer: NonNullable<Item["answer"]>; index: number }) {
  const { sources } = answer
  if (!sources) return null
  const lines = answer.answer.split("\n"), quotes = answer.quote.split("\n")
  return <details data-testid={"brief-sources-" + index} style={{ fontSize: "0.94em" }}>
    <summary style={s.link}>逐问核对（{lines.length} 问）</summary>
    {sources.map((ids, j) => <div key={j} data-testid={"brief-source-" + index + "-" + j} style={s.finding}>
      <strong>第 {j + 1} 问</strong>
      <div style={s.body}>{lines[j]}</div>
      {ids.map(id => <blockquote key={id} style={s.quote}>{quotes[id]}
        {text.indexOf(quotes[id]) !== text.lastIndexOf(quotes[id]) && <div style={s.muted}>原文多处出现，请对照上下文。</div>}
      </blockquote>)}
    </div>)}
  </details>
}

type ResultSession = Pick<Session, "send"> & Partial<Pick<Session, "revision" | "revise">>

export function RevisionEditor({ run, edit, session, disabled }: {
  run: Run; edit: Revision; session: ResultSession; disabled: boolean
}) {
  const { index, text, plan } = edit
  const { send, revise } = session
  const doc = run.brief.docs[index]
  const error = validateRevision(run, edit)
  const heading = useRef<HTMLDivElement>(null)
  useEffect(() => { heading.current?.focus() }, [plan?.token])
  return <fieldset style={s.card} disabled={disabled} data-testid={plan ? "brief-revision-plan" : "brief-revision-editor"}
    data-action={plan?.action}>
    <div style={s.row} ref={heading} tabIndex={-1}>
      <strong>{plan ? actions[plan.action] : "更换正文"} · 第 {index + 1} 份</strong>
      <button type="button" style={s.link} data-testid="brief-revision-cancel" onClick={() => void send("cancel")}>取消</button>
    </div>
    {!plan ? <>
      <label>新正文 <span style={s.muted}>{characters(text ?? "")} / 6,000 字</span>
        <textarea style={s.input} rows={5} data-testid="brief-revision-text" value={text ?? ""}
          onChange={e => revise?.(index, e.target.value)} />
      </label>
      {error && <div role="status" style={s.note}>{error}</div>}
      <button type="button" style={s.button} data-testid="brief-revision-preview" disabled={!!error}
        onClick={() => void send("reviewChange")}>预览影响</button>
    </> : <>
      <strong><bdi>{doc.title}</bdi> · 第 {plan.version - 1} 版 → 第 {plan.version} 版</strong>
      {plan.action === "withdraw" ? <div style={s.note}>
        将从本次交付删除这份材料、问题、答案和核查内容，无法撤销。只保留版本与请求记录。不会再发送这份材料，已发送或复制的内容无法收回。
      </div> : <>
        {plan.action === "replace" ? <>
          <div style={s.note}>判断要重做。将清除这份的旧正文与结果，即使重做失败也不会恢复旧稿。</div>
          <DispatchPlan action="replace" receiver={plan.receiver} brief={run.brief} dispatch={plan.dispatch} />
          <Capacity rows={plan.windows} />
          <div style={s.body}>共同要求 · {run.brief.goal}</div>
          {doc.question && <div style={s.body}>问题 · {doc.question}</div>}
          {doc.claim && <div style={s.body}>待核说法 · {doc.claim}</div>}
        </> : <div style={s.note}>仅换行格式或末尾换行变化，原文引句仍可逐字查到。保留答案和核查结果。</div>}
        <details>
          <summary style={s.link}>对照两版正文</summary>
          <strong>原正文</strong><div style={s.body}>{doc.text}</div>
          <strong>新正文</strong><div style={s.body}>{text}</div>
        </details>
      </>}
      {plan.action !== "replace" && <div style={s.note}>仅在本机更新，向模型发送 0 次请求。</div>}
      {run.items.length > 1 && <div style={s.note}>其余各份保持原状，不重发。</div>}
      <button type="button" data-testid="brief-revision-confirm" style={plan.action === "withdraw" ? { ...s.button, color: tokens.danger } : s.primary}
        onClick={() => void send("applyChange")}>
        {plan.action === "withdraw" ? "确认撤回" : plan.action === "relink" ? "确认只更新出处" : "确认只重做这份"}
      </button>
    </>}
  </fieldset>
}

export function Results({ session, run, disabled }: { session: ResultSession; run: Run; disabled: boolean }) {
  const [confirm, setConfirm] = useState(false)
  const [split, setSplit] = useState<{ run: Run; indices: number[] }>()
  // Even refreshing the same attempt replaces the receipt the user reviewed.
  const selection = !disabled && split?.run === run ? split.indices : undefined
  useEffect(() => { if (disabled) setSplit(undefined) }, [disabled])
  const [copy, setCopy] = useState<{ value: string; manual: boolean }>()
  const { send, revise, revision } = session
  const { brief, items, running } = run
  const pending = items.filter(unresolved)
  const candidates = splitCandidates(run)
  const auditing = auditMode(brief.review)
  const counts = items.map(item => flagged(item).length)
  const concerns = counts.reduce((a, b) => a + b, 0)
  const cards = useRef<(HTMLDivElement | null)[]>([])
  const done = items.filter(item => item.status === "done").length
  const active = items.filter(item => item.status !== "withdrawn").length
  const output = formatBrief(run)
  const perItem = brief.docs.some(d => d.model)
  async function copyAnswer() {
    try {
      await navigator.clipboard.writeText(output)
      setCopy({ value: output, manual: false })
    } catch { setCopy({ value: output, manual: true }) }
  }
  return <div data-testid="brief-state" data-running={running} data-run-id={run.run_id}>
    <div style={s.note}>{run.separated ? (running ? "逐件补做中" : "上次逐件补做") : methods[brief.mode]} · {perItem ? "接收方见各份结果" : <bdi>{run.receiver}</bdi>}
      <div style={s.body}>{brief.goal}</div>
    </div>
    <div style={s.row}>
      <strong role="status">{!active ? "已全部撤回" : running ? "交付中" : done === active ? "全部交付" : "部分未完成"}
        {active > 0 && " · " + done + "/" + active + " 份"}{active < items.length && active > 0 && " · 已撤回 " + (items.length - active) + " 份"}</strong>
      {running && <button style={s.button} type="button" disabled={disabled} data-testid="brief-stop"
        onClick={() => void send("stop")}>停止全部</button>}
    </div>
    <RequestHistory run={run} />
    <BriefComparison run={run} />
    {!running && brief.mode === "direct" && <div style={s.note}>一起阅读时，各份答案可能互相引用。无法单独换版或撤回。</div>}
    {auditing && active > 0 && <div style={s.note} data-testid="brief-audit-summary">
      <strong>{brief.review === "audit" ? "先独立取证" : "逐项自查"} · {concerns} 项待复核</strong>
      {done < active && <span> · {active - done} 份未核完</span>}
      <div>初答未改写。{auditScope}</div>
      {concerns > 0 && items.length > 1 && <div style={s.row}>
        {counts.map((count, i) => count > 0 && <button key={i} type="button" style={s.button}
          onClick={() => { cards.current[i]?.focus(); cards.current[i]?.scrollIntoView({ block: "start" }) }}>
          复核第 {i + 1} 份（{count} 项）
        </button>)}
      </div>}
    </div>}
    {items.map((item, i) => {
      const doc = brief.docs[i]
      const version = run.versions?.[i]
      if (item.status === "withdrawn") return <div data-testid={"brief-item-" + i} key={i} style={s.card}
        data-version={version} data-status="withdrawn">第 {i + 1} 份 · 已撤回 · 第 {version} 版</div>
      const allowStop = running && (brief.mode !== "direct" || run.separated) && !unresolved(item) && item.status !== "done"
      const phase = auditing && item.status === "checking" && brief.review === "audit" && item.evidence == null
        ? "独立取证中" : phases[item.status]
      return <div data-testid={"brief-item-" + i} key={i} data-status={item.status} data-version={version} style={s.card}
        tabIndex={-1} ref={el => { cards.current[i] = el }}>
        <div style={s.row}>
          <strong>{i + 1}. <bdi>{doc.title}</bdi>{version && " · 第 " + version + " 版"}</strong>
          <span>{phase}</span>
          {allowStop && <button type="button" disabled={disabled} style={s.link} data-testid={"brief-stop-" + i}
            onClick={() => void send("stop", i)}>停止这份</button>}
        </div>
        {perItem && <div style={s.muted} data-testid={"brief-receiver-" + i}>接收方 <bdi>{recipient(run.receiver, doc.model)}</bdi></div>}
        {item.error && <div style={s.error}>{item.error}</div>}
        {auditing && item.answer && <strong style={{ color: counts[i] ? tokens.warningText : tokens.text }}>
          {!item.audit ? "初答未核完" : counts[i] ? "初答 · " + counts[i] + " 项待复核" : "初答 · 暂未发现疑点"}
        </strong>}
        {item.answer && <>
          <div style={s.body} data-testid={"brief-answer-" + i}>{item.answer.answer}</div>
          <Excerpts id={"brief-answer-quote-" + i} quote={item.answer.quote} />
        </>}
        {timeNotices(item, doc.text).map((note, j) => <div key={j} style={s.note} data-testid={"brief-time-" + i + "-" + j}>
          <strong style={{ color: tokens.warningText }}>时间待核对</strong> · {note}
        </div>)}
        {auditing && <AuditDetails item={item} index={i} />}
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
        {item.answer && <QuestionSources index={i} text={doc.text} answer={item.answer} />}
        {canRevise(run, i) && !revision && <div style={s.row}>
          <button type="button" disabled={disabled || confirm} data-testid={"brief-replace-" + i} style={s.link}
            onClick={() => revise?.(i, doc.text)}>更换正文</button>
          <button type="button" disabled={disabled || confirm} data-testid={"brief-withdraw-" + i} style={s.link}
            onClick={() => void send("reviewChange", i)}>撤回这份</button>
        </div>}
        {revision?.index === i && <RevisionEditor run={run} edit={revision} session={session} disabled={disabled} />}
      </div>
    })}
    {!auditing && <div style={s.muted}>引文仅用于回查。请核对关键结论及适用条件。</div>}
    {!running && !revision && !!pending.length && (selection
      ? <SplitPreview run={run} indices={selection} select={indices => setSplit({ run, indices })}
          cancel={() => setSplit(undefined)} confirm={() => void send("split", selection)} />
      : <div style={s.note}>
        <DispatchPlan action="retry" receiver={run.receiver} brief={brief} items={items} dispatch={run.retry_plan} />
        {!!candidates.length && <div>{pending.length === 1 ? "仅剩一份缺答，两种方式都只发这一份。"
          : candidates.length === 1 ? "逐件补做只发缺答的那一份。" : "原方式一起阅读缺答材料。逐件补做可选范围，分开阅读。"}</div>}
        <div style={s.row}>
          {!!candidates.length && <button style={s.button} type="button" disabled={disabled} data-testid="brief-split"
            onClick={() => { setConfirm(false); setSplit({ run, indices: candidates }) }}>逐件补做</button>}
          <button style={s.primary} type="button" disabled={disabled} data-testid="brief-retry"
            onClick={() => void send("retry")}>确认补做 {pending.length} 份</button>
        </div>
      </div>)}
    {!revision && <div style={s.row}>
      {items.some(item => item.answer) && <button style={s.button} type="button" disabled={disabled} data-testid="brief-copy"
        onClick={copyAnswer}>{concerns ? "复制初答和疑点" : done === active ? "复制合并稿" : "复制已有结果"}</button>}
      {!running && !confirm && !selection && <button type="button" style={s.link} data-testid="brief-clear" disabled={disabled}
        onClick={() => setConfirm(true)}>清空交付</button>}
    </div>}
    {!revision && copy?.value === output && <div role="status">{copy.manual ? <>
      未能写入剪贴板，请在下方手动复制。
      <textarea readOnly style={s.input} aria-label="待复制的合并稿" onFocus={e => e.target.select()} rows={5} value={output} />
    </> : "已复制"}</div>}
    {!running && confirm && <div style={s.note}>清除此对话中的本次交付和材料？无法撤销。保留当前表单文字，方便修改后再次提交。{perItem && "分件型号会恢复默认。"}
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
  request: { borderTop: "1px solid " + tokens.border, paddingBlock: 4, color: tokens.text, lineHeight: 1.5 },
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
  finding: { borderTop: "1px solid " + tokens.border, marginTop: 8, paddingTop: 8 },
  error: { color: tokens.danger, marginBlock: 5 },
}
