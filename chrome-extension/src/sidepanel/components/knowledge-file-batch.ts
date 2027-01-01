import type { AgentAction } from "../store/agentStore"
import { knowledgePreviewSendFailureText, newKnowledgePreviewRequestId } from "../utils/knowledge-preview"

type ImportFile = { name: string; content: string }
type Item = { files: readonly File[]; index: number; id: string; file?: ImportFile }

// The reducer preserves the exact payload object through parsing and edits.
// Keep File handles outside the wire payload, scoped to this one open preview.
const selections = new WeakMap<object, Item>()
export function currentFileSelection(payload: object | undefined) {
  return payload ? selections.get(payload) : undefined
}

export function filePreview(files: readonly File[], index = 0): AgentAction {
  const file = files[index]
  if (!file) return { type: "CLEAR_KNOWLEDGE_PREVIEW" }
  const id = newKnowledgePreviewRequestId()
  const payload = {}
  selections.set(payload, { files, index, id })
  return {
    type: "SET_KNOWLEDGE_PREVIEW", pendingId: id,
    preview: {
      title: file.name.replace(/\.[^.]+$/, ""), description: "", preview: "正在解析…",
      char_count: 0, payload,
    },
  }
}

export function readFilePreview(item: Item, dispatch: (action: AgentAction) => void) {
  const file = item.files[item.index]!
  const reader = new FileReader()
  let active = true
  const failed = (reason: string) => {
    if (active) dispatch({ type: "SET_KNOWLEDGE_PREVIEW", replyId: item.id,
      preview: { preview: "预览失败：" + reason } })
  }
  reader.onerror = () => failed("无法读取此文件，请重新选择。")
  reader.onload = async () => {
    if (!active) return
    const content = typeof reader.result === "string" ? reader.result.split(",")[1] : ""
    if (!content) return failed("文件为空或无法读取。")
    item.file = { name: file.name, content }
    try {
      // user_gesture on a preview also authorizes model-generated suggestions.
      // Selection requests parsing only. Import has its own explicit click.
      const reply = await chrome.runtime.sendMessage({ type: "knowledge.preview", id: item.id, file: item.file })
      const failure = knowledgePreviewSendFailureText(reply)
      if (failure) failed(failure)
    } catch {
      failed("扩展后台未响应，请检查桌面连接。")
    }
  }
  try { reader.readAsDataURL(file) }
  catch { failed("无法读取此文件，请重新选择。") }
  return () => {
    active = false
    if (reader.readyState === FileReader.LOADING) reader.abort()
  }
}
