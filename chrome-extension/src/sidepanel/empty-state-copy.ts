import type { ChatSurfaceMode } from "./utils/chat-surface"
import type { CapabilityLevel } from "./types"
import { chatShellEmpty, CHAT_SHELL_TITLE_NONE } from "./chat-shell-copy"

export type EmptyInvite =
  | { label: string; fill: string; kind: "fill" }
  | { label: string; action: "compose" | "packs" | "cockpit"; kind: "action" }

export function emptyStateCopy(
  level: CapabilityLevel,
  pageTitle?: string | null,
  mode: ChatSurfaceMode = "legacy",
): {
  title: string
  hint: string
  items: EmptyInvite[]
  pageChip: string | null
} {
  if (level === "computer") {
    return {
      title: CHAT_SHELL_TITLE_NONE,
      hint: "步骤与确认在确认台。",
      items: [],
      pageChip: null,
    }
  }
  if (mode === "offline") {
    return { title: "欢迎使用 CMspark", hint: "连接桌面端后即可开始对话", items: [], pageChip: null }
  }
  if (mode === "setup" || mode === "grant") {
    return { title: mode === "setup" ? "先选择对话模型" : "等待桌面端授权",
      hint: "在下方打开模型设置，核对连接后继续。", items: [], pageChip: null }
  }
  if (mode === "remote") {
    return {
      title: CHAT_SHELL_TITLE_NONE, hint: "可粘贴内容或添加附件。要读取或操作网页，请在桌面端「浏览器扩展」另行允许远程网页阅读或浏览器交互，每次都需确认。",
      pageChip: null,
      items: [
        { kind: "fill", label: "总结一段文字", fill: "请总结以下内容，列出关键要点：\n" },
        { kind: "fill", label: "润色一封邮件", fill: "请帮我润色这封邮件，保持原意，语气自然：\n" },
        { kind: "fill", label: "从笔记中提取待办", fill: "请从下面的笔记中提取待办事项，列出已知的负责人和截止时间：\n" },
      ],
    }
  }
  const shell = chatShellEmpty(mode === "unknown" ? null : pageTitle ?? null)
  return {
    title: shell.title,
    hint: "",
    items: shell.chips.map((c) => ({ kind: "fill" as const, label: c.label, fill: c.fill })),
    pageChip: shell.pageChip,
  }
}
