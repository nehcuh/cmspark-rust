// Skill-craft: extract reusable skills from conversation history

import { useState, useEffect, useCallback, useRef } from "react"
import { useAgentStore } from "../store/agentStore"
import { Modal } from "./ui/Modal"
import { tokens } from "../ui/tokens"

interface SkillParameter {
  name: string
  type: "string" | "number" | "boolean"
  required: boolean
  default?: string
  description: string
}

interface LocalCraftedSkill {
  name: string
  description: string
  type: "prompt_template" | "tool_chain"
  parameters?: SkillParameter[]
  body: string
}

type PanelStep = "select" | "loading" | "preview" | "saving" | "confirm"
type CraftReview = {count_id:string; excerpts:number; estimated_calls:number; output_tokens:number; duplicate:boolean}

export function SkillCraftPanel({ onClose }: { onClose: () => void }) {
  const { state } = useAgentStore()
  const [step, setStep] = useState<PanelStep>("select")
  const [messageCount, setMessageCount] = useState(10)
  const [craftedSkill, setCraftedSkill] = useState<LocalCraftedSkill | null>(null)
  const [craftedSourceTaints, setCraftedSourceTaints] = useState<number | null>(null)
  const [craftedSourceThreadId, setCraftedSourceThreadId] = useState<string | null>(null)
  const [editName, setEditName] = useState("")
  const [editDesc, setEditDesc] = useState("")
  const [editType, setEditType] = useState<"prompt_template" | "tool_chain">("prompt_template")
  const [editBody, setEditBody] = useState("")
  const [error, setError] = useState("")

  const pending = useRef("")
  const native = !!state.config?.native_approval_policy
  const [review, setReview] = useState<CraftReview | null>(null)
  const [progress, setProgress] = useState("")
  const cancel = useCallback(() => {
    const target = pending.current
    pending.current = ""
    if (target.startsWith("skill-craft:")) {
      void chrome.runtime.sendMessage({type:"pack.distill_cancel", target_id:target, user_gesture:true, id:crypto.randomUUID()}).catch(() => {})
    }
  }, [])
  const [evidence, setEvidence] = useState("")
  const hasMessages = state.messages.length > 0

  useEffect(() => {
    pending.current = ""
    setStep("select")
    setEvidence("")
    setCraftedSkill(null)
    setCraftedSourceTaints(null)
    setCraftedSourceThreadId(null)
    setError("")
    setReview(null)
    setProgress("")
    return cancel
  }, [state.activeThreadId, state.activeThreadSelectionRevision, cancel])

  useEffect(() => {
    if (step !== "loading" && step !== "saving") return
    const timer = setTimeout(() => {
      cancel()
      setError(step === "loading" ? "未收到提取结果，请检查本机模型后重试。" : "未收到保存结果，请在技能列表中核对。")
      setStep(step === "loading" ? "select" : "preview")
    }, step === "loading" ? (native ? (review ? 970000 : 65000) : 50000) : 12000)
    return () => clearTimeout(timer)
  }, [step, review, cancel, native])

  // Only this dialog's outstanding request can populate the editor.
  useEffect(() => {
    const listener = (msg: any) => {
      if (!pending.current || msg.id !== pending.current || (msg.thread_id && msg.thread_id !== state.activeThreadId)) return
      if (msg.type === "error") {
        setStep(pending.current.startsWith("skill-save:") ? "preview" : "select")
        setError(msg.error || "操作未成功，请重试。")
        pending.current = ""
        return
      }
      if (msg.type === "skill.imported" && pending.current.startsWith("skill-save:")) {
        pending.current = ""
        onClose()
        return
      }
      if (msg.type === "skill.craft_count" && pending.current.startsWith("skill-craft:") &&
          typeof msg.count_id === "string" && Number.isInteger(msg.excerpts) && msg.excerpts > 0) {
        pending.current = ""
        setReview(msg)
        setStep("confirm")
        return
      }
      if (msg.type === "skill.craft_progress" && pending.current.startsWith("skill-craft:") &&
          Number.isInteger(msg.done_batches) && Number.isInteger(msg.total_batches)) {
        setProgress("已完成 " + msg.done_batches + " / " + msg.total_batches + " 批")
        return
      }
      if (msg.type === "skill.crafted" && pending.current.startsWith("skill-craft:")) {
        pending.current = ""
        setEvidence(typeof msg.evidence === "string" ? msg.evidence : "")
        if (msg.error) {
          setError(msg.error)
          setStep("select")
          return
        }
        if (msg.skill) {
          const s = msg.skill
          setCraftedSkill(s)
          setCraftedSourceTaints(
            typeof msg.source_taints === "number" && Number.isSafeInteger(msg.source_taints)
              ? msg.source_taints
              : null,
          )
          setCraftedSourceThreadId(
            typeof msg.thread_id === "string" && msg.thread_id
              ? msg.thread_id
              : state.activeThreadId,
          )
          setEditName(s.name)
          setEditDesc(s.description)
          setEditType(s.type)
          setEditBody(s.body)
          // If already auto-saved by companion, skip preview and go to "saved" state
          if (msg.auto_saved) {
            chrome.runtime.sendMessage({ type: "skill.list" })
            onClose()
            return
          }
          setStep("preview")
        } else {
          setError(msg.reason || "未发现可提取的操作模式")
          setStep("select")
        }
      }
    }
    chrome.runtime.onMessage.addListener(listener)
    return () => chrome.runtime.onMessage.removeListener(listener)
  }, [state.activeThreadId, onClose])

  const send = useCallback((frame: Record<string, unknown>, saving: boolean) => {
    if (pending.current) return
    const id = (saving ? "skill-save:" : "skill-craft:") + crypto.randomUUID()
    pending.current = id
    const fail = () => {
      if (pending.current !== id) return
      pending.current = ""
      setError("请先连接工作区，再重新提交。")
      setStep(saving ? "preview" : "select")
    }
    try {
      chrome.runtime.sendMessage({ ...frame, id, user_gesture: true }, reply => {
        if (chrome.runtime.lastError || reply?.ok === false) fail()
      })
    } catch { fail() }
  }, [])

  const handleStartCraft = useCallback((approved?: CraftReview) => {
    setReview(approved || null)
    setProgress("")
    setError("")
    setStep("loading")
    send({
      type: "skill.craft",
      thread_id: state.activeThreadId,
      message_count: messageCount,
      ...(approved ? {count_id:approved.count_id,repeat:approved.duplicate} : native ? {count_only:true} : {}),
    }, false)
  }, [state.activeThreadId, messageCount, send, native])

  const handleSave = useCallback(() => {
    // Validate name
    const trimmedName = editName.trim()
    if (!trimmedName) {
      setError("请输入有效的技能名称")
      return
    }
    setError("")
    setStep("saving")

    const body = editBody
    const paramsYaml = craftedSkill?.parameters
      ? "parameters:\n" + (craftedSkill.parameters || []).map(p =>
          `  ${p.name}:\n    type: ${p.type}\n    required: ${p.required}\n    default: ${p.default || ""}\n    description: ${p.description}`
        ).join("\n") + "\n"
      : ""

    const markdown = [
      "---",
      `name: ${JSON.stringify(trimmedName)}`,
      `description: ${JSON.stringify(editDesc)}`,
      `type: ${editType}`,
      paramsYaml,
      "---",
      "",
      body,
    ].join("\n")

    send({
      type: "skill.import",
      content: markdown,
      ...(craftedSourceTaints !== null ? { source_taints: craftedSourceTaints } : {}),
      ...(craftedSourceThreadId ? { source_thread_id: craftedSourceThreadId } : {}),
    }, true)
  }, [editName, editDesc, editType, editBody, craftedSkill, craftedSourceTaints, craftedSourceThreadId, send])

  return (
    // Conditionally mounted by the parent ({craftOpen && <SkillCraftPanel/>}),
    // so when we render we are open. <Modal> adds the focus trap + Escape +
    // focus-restore this panel previously lacked (backdrop click was its only
    // dismiss path). open is pinned true because mount/unmount is the gate.
    <Modal
      open={true}
      onClose={onClose}
      overlayStyle={styles.overlay}
      panelStyle={styles.panel}
      ariaLabel="提取技能"
    >
        <div style={styles.header}>
          <span style={styles.title}>提取技能</span>
          <button style={styles.closeBtn} onClick={onClose}>✕</button>
        </div>

        {step === "select" && (
          <div style={styles.body}>
            {error && <div style={styles.error}>{error}</div>}
            <div style={styles.label}>分析范围</div>
            <div style={styles.radioGroup}>
              <label style={styles.radio}>
                <input type="radio" checked={messageCount === 0} onChange={() => setMessageCount(0)} />
                整个线程对话 ({state.messages.length} 条消息)
              </label>
              <label style={styles.radio}>
                <input type="radio" checked={messageCount === 10} onChange={() => setMessageCount(10)} />
                最近 10 轮对话
              </label>
              <label style={styles.radio}>
                <input type="radio" checked={messageCount === 5} onChange={() => setMessageCount(5)} />
                最近 5 轮对话
              </label>
            </div>
            <div style={styles.actions}>
              <button style={styles.cancelBtn} onClick={onClose}>取消</button>
              <button
                style={{ ...styles.primaryBtn, opacity: hasMessages ? 1 : 0.5 }}
                disabled={!hasMessages}
                onClick={() => handleStartCraft()}
              >
                {native ? "核对范围" : "开始分析"}
              </button>
            </div>
            {!hasMessages && <div style={styles.hint}>当前线程没有消息，请先进行对话</div>}
          </div>
        )}

        {step === "confirm" && review && (
          <div style={styles.body}>
            <div style={styles.label}>将分批分析 {review.excerpts} 条脱敏消息摘录</div>
            <p style={styles.hint}>预计调用本机模型 {review.estimated_calls} 次，最多输出 {review.output_tokens.toLocaleString()} tokens。每条消息取前 400 字，最多运行 15 分钟。技能草稿需你核对引文后手动保存。</p>
            {review.duplicate && <p role="alert" style={styles.error}>相同内容已分析过。再次生成会重新调用模型。</p>}
            <div style={styles.actions}>
              <button style={styles.cancelBtn} onClick={() => {setStep("select"); setReview(null)}}>重新选择</button>
              <button style={styles.primaryBtn} onClick={() => handleStartCraft(review)}>{review.duplicate ? "确认再次分析" : "确认分析"}</button>
            </div>
          </div>
        )}

        {step === "loading" && (
          <div style={styles.body}>
            <div style={styles.loading}>
              <div style={styles.spinner} />
              <div style={styles.loadingText}>{progress || (native && !review ? "正在核对摘录数量…" : "正在分析对话历史…")}</div>
              {native ? <button style={styles.cancelBtn} onClick={() => {cancel(); setStep("select"); setReview(null)}}>停止分析</button>
                : <div style={styles.loadingHint}>这会调用 LLM 分析对话中的操作模式</div>}
            </div>
          </div>
        )}

        {step === "preview" && (
          <div style={styles.body}>
            {error && <div role="alert" style={styles.error}>{error}</div>}
            {evidence && <div style={styles.label}>原文依据 · {evidence}</div>}
            <div style={styles.fieldGroup}>
              <label style={styles.label}>名称</label>
              <input style={styles.input} value={editName} onChange={e => setEditName(e.target.value)} />
            </div>
            <div style={styles.fieldGroup}>
              <label style={styles.label}>描述</label>
              <input style={styles.input} value={editDesc} onChange={e => setEditDesc(e.target.value)} />
            </div>
            <div style={styles.fieldGroup}>
              <label style={styles.label}>类型</label>
              <select style={styles.select} value={editType} onChange={e => setEditType(e.target.value as any)}>
                <option value="prompt_template">prompt_template (提示模板)</option>
                <option value="tool_chain">tool_chain (工具链)</option>
              </select>
            </div>
            <div style={styles.fieldGroup}>
              <label style={styles.label}>正文</label>
              <textarea
                style={styles.textarea}
                value={editBody}
                rows={10}
                onChange={e => setEditBody(e.target.value)}
              />
            </div>
            <div style={styles.actions}>
              <button style={styles.cancelBtn} onClick={onClose}>取消</button>
              <button style={styles.secondaryBtn} onClick={() => setStep("select")}>重新分析</button>
              <button style={styles.primaryBtn} onClick={handleSave}>保存技能</button>
            </div>
          </div>
        )}

        {step === "saving" && (
          <div style={styles.body}>
            <div style={styles.loading}>
              <div style={styles.spinner} />
              <div style={styles.loadingText}>正在保存技能...</div>
            </div>
          </div>
        )}
    </Modal>
  )
}

const styles: Record<string, React.CSSProperties> = {
  overlay: {
    position: "absolute",
    inset: 0,
    background: "rgba(0,0,0,0.3)",
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    zIndex: 200,
  },
  panel: {
    width: "90%",
    maxWidth: 340,
    background: "#fff",
    borderRadius: 10,
    boxShadow: "0 8px 32px rgba(0,0,0,0.18)",
    overflow: "hidden",
  },
  header: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    padding: "12px 16px",
    borderBottom: "1px solid #eee",
  },
  title: {
    fontSize: 14,
    fontWeight: 600,
  },
  closeBtn: {
    width: 24,
    height: 24,
    borderRadius: 4,
    border: "none",
    background: "transparent",
    cursor: "pointer",
    fontSize: 14,
    color: "#999",
  },
  body: {
    padding: "16px",
  },
  error: {
    padding: "8px 12px",
    background: "#FFF3E0",
    border: "1px solid #FFB74D",
    borderRadius: 6,
    fontSize: 12,
    color: "#E65100",
    marginBottom: 12,
  },
  label: {
    display: "block",
    fontSize: 12,
    fontWeight: 600,
    color: "#555",
    marginBottom: 6,
  },
  radioGroup: {
    display: "flex",
    flexDirection: "column",
    gap: 8,
    marginBottom: 16,
  },
  radio: {
    fontSize: 12,
    color: "#333",
    display: "flex",
    alignItems: "center",
    gap: 6,
    cursor: "pointer",
  },
  actions: {
    display: "flex",
    gap: 8,
    justifyContent: "flex-end",
  },
  cancelBtn: {
    padding: "6px 14px",
    borderRadius: 6,
    border: "1px solid #ddd",
    background: "#fff",
    cursor: "pointer",
    fontSize: 12,
    color: "#666",
  },
  primaryBtn: {
    padding: "6px 14px",
    borderRadius: 6,
    border: "none",
    background: tokens.accent,
    color: "#fff",
    cursor: "pointer",
    fontSize: 12,
    fontWeight: 500,
  },
  secondaryBtn: {
    padding: "6px 14px",
    borderRadius: 6,
    border: `1px solid ${tokens.accent}`,
    background: "#fff",
    color: tokens.accent,
    cursor: "pointer",
    fontSize: 12,
  },
  hint: {
    marginTop: 10,
    fontSize: 11,
    color: "#999",
    textAlign: "center",
  },
  loading: {
    display: "flex",
    flexDirection: "column",
    alignItems: "center",
    padding: 20,
  },
  spinner: {
    width: 32,
    height: 32,
    border: "3px solid #e0e0e0",
    borderTop: `3px solid ${tokens.accent}`,
    borderRadius: "50%",
    animation: "cmspark-spin 0.8s linear infinite",
  },
  loadingText: {
    marginTop: 12,
    fontSize: 13,
    color: "#333",
    fontWeight: 500,
  },
  loadingHint: {
    marginTop: 4,
    fontSize: 11,
    color: "#999",
  },
  fieldGroup: {
    marginBottom: 12,
  },
  input: {
    width: "100%",
    padding: "5px 8px",
    border: "1px solid #ddd",
    borderRadius: 4,
    fontSize: 12,
    fontFamily: "inherit",
    boxSizing: "border-box",
  },
  select: {
    width: "100%",
    padding: "5px 8px",
    border: "1px solid #ddd",
    borderRadius: 4,
    fontSize: 12,
    fontFamily: "inherit",
    boxSizing: "border-box",
  },
  textarea: {
    width: "100%",
    padding: "6px 8px",
    border: "1px solid #ddd",
    borderRadius: 4,
    fontSize: 11,
    fontFamily: "monospace",
    resize: "vertical",
    boxSizing: "border-box",
    minHeight: 120,
  },
}
