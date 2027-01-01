import { contextBarOverflowTabsForLevel, contextBarTabsForLevel, type ContextBarTabId } from "../mode/mode-controller"
import type { CapabilityLevel } from "../types"

export function toolGroups(level: CapabilityLevel): { title: "当前任务" | "其他工具"; ids: ContextBarTabId[] }[] {
  return [
    { title: "当前任务", ids: contextBarTabsForLevel(level) },
    { title: "其他工具", ids: contextBarOverflowTabsForLevel(level) },
  ]
}

// The directory, conversation shortcuts and composer use the same target names.
// Display order may differ. Navigation never changes which tools are authorized.
export const PANEL_INFO = {
  tabs: { label: "浏览器标签页", hint: "选择要带入对话的网页", group: "查找资料" },
  knowledge: { label: "知识", hint: "导入文档，选择对话可引用的资料", group: "查找资料" },
  meeting: { label: "会议", hint: "查阅转写、纪要和录制，或开始会议", group: "查找资料" },
  packs: { label: "场景与专家", hint: "按任务或角色选模板，管理本对话的工作目录", group: "用于对话" },
  skills: { label: "技能", hint: "管理可复用的步骤，按需用于对话", group: "用于对话" },
  board: { label: "任务板", hint: "跟踪对话中的子任务、进度与执行结果，按材料交付及核查", group: "追踪执行" },
  history: { label: "操作记录", hint: "核对工具调用、失败原因与操作日志", group: "追踪执行" },
  mcp: { label: "MCP", hint: "连接外部工具服务器，检查连接状态", group: "管理连接" },
  apps: { label: "应用", hint: "管理本机应用和允许使用的操作", group: "管理连接" },
} as const satisfies Record<ContextBarTabId, { label: string; hint: string; group: string }>

export function resourceDirectory(query: string) {
  const words = query.trim().toLocaleLowerCase().split(/\s+/)
  const groups = new Map<string, ContextBarTabId[]>()
  for (const id of Object.keys(PANEL_INFO) as ContextBarTabId[]) {
    const { label, hint, group } = PANEL_INFO[id]
    const text = `${group} ${label} ${hint} /${id}`.toLocaleLowerCase()
    if (!words.every(word => text.includes(word))) continue
    if (!groups.has(group)) groups.set(group, [])
    groups.get(group)!.push(id)
  }
  return [...groups].map(([title, ids]) => ({ title, ids }))
}
