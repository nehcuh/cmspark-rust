import type { CSSProperties } from "react"
import { tokens } from "../ui/tokens"
import type { KnowledgeMeta } from "../types"
import type { Impact, MaterialCheck, Source } from "../utils/material-check"

const title = {
  lookup_only: "验收项清单",
  materials_complete: "各项均有通过记录",
  records_absent: "本次所选资料缺少测试记录",
  incomplete: "部分验收项缺少通过记录",
  conflict: "测试记录有冲突",
  version_mismatch: "测试版本不匹配",
  stale_input: "材料已变化，需重新核对",
  unavailable: "核对结果不完整，请刷新任务板",
}
const tasks: Record<string, string> = { A: "变更清单", B: "测试记录", C: "验收规则", D: "汇总" }
const kinds = { change: "变更清单", test: "测试记录", policy: "验收规则" }
const previous = { passed: "通过", failed: "失败", missing: "缺证", conflict: "冲突" }
const reason = { unchanged: "判断未变", reference: "判断未变，仅更新出处", conflict: "出现冲突", lost: "依据已缺失", changed: "判断已改变", uncertain: "无法确认" }
const resolve = "先核对测试环境和适用范围。仍有分歧时，请负责人确认适用环境或安排复测。"
const retained = { passed: "判断未变", missing: "仍需补证", failed: "仍有失败记录", conflict: "仍有冲突" }
const button: CSSProperties = { font: "inherit", cursor: "pointer", padding: "4px 0", border: 0, background: "transparent", color: tokens.accentText }

export function openMaterialPanel(panel: "board" | "knowledge") {
  window.dispatchEvent(new CustomEvent("cmspark:open-context-panel", { detail: { panel } }))
}

export function MaterialCheckHelp() {
  return <details style={{ marginTop: 8, color: tokens.text }}>
    <summary style={{ cursor: "pointer" }}>如何核对测试覆盖？</summary>
    <div>支持材料核对的桌面版可比对变更清单、验收规则和测试记录。每份资料用一个 TXT 文件，正文只放对应的 JSON 对象。</div>
    <details style={{ overflowWrap: "anywhere" }}>
      <summary style={{ cursor: "pointer" }}>查看三份文件的格式示例</summary>
      <div>变更清单</div><code>{'{"kind":"change","revision":"r2","requires":["refund"],"text":"调整退款"}'}</code>
      <div>验收规则</div><code>{'{"kind":"policy","revision":"p1","text":"需要同一构建的测试记录"}'}</code>
      <div>测试记录</div><code>{'{"kind":"test","revision":"t2","tested":"r2","passed":["refund"],"failed":[],"text":"退款测试通过"}'}</code>
    </details>
    <div>在「知识」里导入文本，选「按需」勾选原件。回到对话发送「请核对本次改动的测试覆盖，不启动子任务」。确认前请核对材料和接收模型。</div>
    <button type="button" style={button} onClick={() => openMaterialPanel("knowledge")}>选择资料</button>
  </details>
}

/** The chat is a historical receipt. Only the open board polls for changes. */
export function MaterialCheckCard({ check, history = false, archived = false, docs = [], readOnly = false }: {
  check: MaterialCheck
  history?: boolean
  archived?: boolean
  docs?: readonly Pick<KnowledgeMeta, "id" | "title">[]
  readOnly?: boolean
}) {
  const source = (s: Source) => {
    const title = docs.find(d => d.id === s.id)?.title
    const duplicate = title && "sources" in check && check.sources.some(other =>
      other.id !== s.id && docs.some(d => d.id === other.id && d.title === title))
    const name = duplicate ? title + "（" + s.id + "）" : title || s.id
    return <span key={s.id} style={{ display: "block" }}>
      <bdi>{name}</bdi> · 版本 <bdi>{s.revision}</bdi>{s.tested && <> · 测试构建 <bdi>{s.tested}</bdi></>}
      {!history && !archived && !readOnly && title && s.digest && <button type="button"
        aria-label={"查看原件 " + name + " 版本 " + s.revision}
        style={{ ...button, paddingInline: 6 }}
        onClick={() => window.dispatchEvent(new CustomEvent("cmspark:open-knowledge", { detail: { id: s.id, evidence: s } }))}>查看原件</button>}
    </span>
  }
  const claims = "claims" in check ? check.claims : []
  const covered = claims.filter(c => c.passed.length && !c.failed.length)
  const gaps = claims.filter(c => !c.passed.length || c.failed.length)
  const warning = check.status !== "lookup_only" && check.status !== "materials_complete"
  const recovery = ["stale_input", "conflict", "incomplete", "records_absent", "version_mismatch"].includes(check.status)
  const impact = check.status === "stale_input" ? check.impact : undefined
  const scope = check.status === "stale_input" ? check.scope : undefined
  const scopeChanged = scope && (scope.added > 0 || scope.removed > 0)
  const affected = impact?.filter(c => c.state !== "unchanged" && c.state !== "reference") ?? []
  const updated = impact?.filter(c => c.state === "reference") ?? []
  const stable = impact?.filter(c => c.state === "unchanged" && c.previous === "passed") ?? []
  const pending = impact?.filter(c => c.state === "unchanged" && c.previous !== "passed") ?? []
  const disputes = impact?.filter(c => c.state === "conflict" || (c.state === "unchanged" && c.previous === "conflict")).length ?? 0
  const missing = impact?.filter(c => c.state === "lost" || (c.state === "unchanged" && c.previous === "missing")).length ?? 0
  const referenceName = (id: string) => {
    const name = docs.find(d => d.id === id)?.title
    const duplicate = name && docs.some(d => d.id !== id && d.title === name)
    return <bdi title={id}>{duplicate ? name + "（" + id + "）" : name || id}</bdi>
  }
  const references = (refs: Impact["evidence"], outcome: string) => refs.map(ref => <div key={ref.id}>
    当前{outcome} · <bdi>{ref.revision}</bdi> · {referenceName(ref.id)}
  </div>)
  const delta = (c: Impact) => <div key={c.item} data-item={c.item} data-impact={c.state} style={{ marginBlock: 6 }}>
    <strong><bdi>{c.item}</bdi> · {c.state === "unchanged" ? retained[c.previous] : reason[c.state]}</strong>（原判{previous[c.previous]}）
    {c.evidence.map(ref => <div key={ref.id}>原依据 · {referenceName(ref.id)} · <bdi>{ref.revision}</bdi></div>)}
    {c.current && <>{references(c.current.passed, "通过")}{references(c.current.failed, "失败")}</>}
    {c.state === "changed" && c.previous === "conflict" && <div>仅剩单方记录，不能据此确认修复。</div>}
    {c.state === "uncertain" && <div>请检查原件格式，暂不判断。</div>}
  </div>
  const heading = archived ? "当时的材料核对记录" : history ? "本轮材料核对记录" : "当前材料核对"
  return <section aria-label={heading} data-testid="material-check" data-status={check.status}
    style={{ background: warning ? tokens.warningSoft : tokens.bgMuted, borderRadius: 10, marginTop: 8, padding: "10px 12px",
      fontSize: 12, lineHeight: 1.6, color: tokens.text, overflowWrap: "anywhere", minWidth: 0 }}>
    <div style={{ color: tokens.textSecondary }}>{heading}
      {"target" in check && <> · {check.status === "stale_input" ? "原目标" : "目标"} <bdi>{check.target}</bdi></>}
    </div>
    <strong style={{ fontSize: 13, color: warning ? tokens.warningText : tokens.text }}>
      {scopeChanged ? "验收范围有变，请确认清单" :
        impact ? (affected.length ? `仅需重核 ${affected.length} 项` : "原件已变，各项判断未变") : title[check.status]}
    </strong>
    {check.status === "lookup_only" && <div>{check.items.join("、")}。仅查阅清单，未创建协作计划。</div>}
    {check.status === "stale_input" && (impact ? <>
      {scopeChanged && <div>新增 {scope.added} 项，移出 {scope.removed} 项。原清单中另有 {affected.length} 项需重核。</div>}
      <div>{disputes ? <>待核实的冲突 {disputes} 项 · {resolve}</> : "已有记录无需取舍"}</div>
      {!!missing && <div>需补证 {missing} 项 · 请补充目标构建的测试记录。</div>}
      {affected.map(delta)}
      {updated.map(delta)}
      {!!pending.length && <div>未变项中仍有待处理的记录。{pending.map(delta)}</div>}
      {!!stable.length && <details>
        <summary style={{ cursor: "pointer" }}>判断未变（{stable.length} 项）</summary>
        {stable.map(delta)}
      </details>}
      <div>仅在本机比对，未发送或改写原记录。原授权不沿用。</div>
    </> : <div>原结论已失效。需重核 {check.stale.map(t => t + " " + tasks[t]).join("、")}。</div>)}
    {check.status === "records_absent" && <div>是否已执行测试仍需确认。</div>}
    {check.status === "conflict" && <div>{resolve}</div>}
    {check.status === "version_mismatch" && <div>现有测试针对 {check.observed.join("、")}，不能作为 {check.target} 的通过依据。</div>}
    {gaps.map(c => <div key={c.item} style={{ marginBlock: 6 }}>
      <strong><bdi>{c.item}</bdi> · {c.passed.length ? "结果冲突" : c.failed.length ? "有失败记录" : "缺少通过记录"}</strong>
      {c.passed.length > 0 && <div>记录为通过{c.passed.map(source)}</div>}
      {c.failed.length > 0 && <div>记录为失败{c.failed.map(source)}</div>}
      {c.excluded.length > 0 && <div>构建不同，已排除{c.excluded.map(source)}</div>}
    </div>)}
    {covered.length > 0 && <details>
      <summary style={{ cursor: "pointer" }}>已有通过记录（{covered.length} 项）</summary>
      {covered.map(c => <div key={c.item}><strong>{c.item}</strong>{c.passed.map(source)}
        {c.excluded.length > 0 && <div>构建不同，已排除{c.excluded.map(source)}</div>}
      </div>)}
    </details>}
    {"sources" in check && <details>
      <summary style={{ cursor: "pointer" }}>核对来源（{check.sources.length} 份）</summary>
      {check.sources.map(s => <div key={s.id} style={{ marginTop: 4 }}>
        <strong>{kinds[s.kind]}</strong>{source(s)}{docs.some(d => d.id === s.id && d.title) && <div>编号 <bdi>{s.id}</bdi></div>}
      </div>)}
    </details>}
    <div style={{ marginTop: 4 }}>仅核对材料，不代表已批准发布。</div>
    {history && check.status !== "lookup_only" &&
      <button type="button" style={button} onClick={() => openMaterialPanel("board")}>查看当前任务板</button>}
    {!history && !archived && recovery && !readOnly && (!impact || scopeChanged || affected.length > 0 || pending.length > 0) && <>
      {check.status === "records_absent" ? <div>
        在「知识」中补充目标版本 <bdi>{check.target}</bdi> 的测试记录，在「按需」中连同变更清单和验收规则一起勾选。
      </div> : <div>请在「知识」的「按需」中勾选原件。</div>}
      <div>回到原对话发送「请重新核对测试覆盖」。需再次确认。</div>
      <div>确认前请核对接收模型和所选原件。分派每一步都需单独批准。</div>
      <button type="button" style={button} onClick={() => openMaterialPanel("knowledge")}>选择资料</button>
    </>}
  </section>
}
