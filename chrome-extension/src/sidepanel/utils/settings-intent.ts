/**
 * Lightweight NL intents for configuring CMspark via text / voice in Settings.
 * Pure — no side effects. Keep phrases Chinese-first + a few English aliases.
 */
import type { PackSegment } from "../packs-panel-logic"
import { nativeChatLabels } from "./native-chat"
import { SETTINGS_CATEGORIES, SETTINGS_DESTINATIONS, type SettingsDestinationId } from "./settings-navigation"

export type SettingsIntent =
  | { type: "set_dictation_mode"; mode: "classic" | "continuous" }
  | { type: "set_hotkey_enabled"; enabled: boolean }
  | { type: "set_asr_refiner"; enabled: boolean }
  | { type: "set_stt_engine"; engine: "browser" | "local" }
  | { type: "set_realtime_streaming"; enabled: boolean }
  | { type: "open_meeting" }
  | { type: "open_packs"; packSegment?: PackSegment }
  | { type: "enable_hotkey_default" }
  | { type: "unknown"; reason: string }

export type ReasoningDisplay = "always_collapsed" | "auto_live" | "always_open"
export const REASONING_DISPLAY_STORAGE_KEY = "cmspark.ui.show_reasoning"
export const REASONING_DISPLAY_NAMES: Record<ReasoningDisplay, string> = {
  always_collapsed: "默认折叠",
  auto_live: "仅推理时展开",
  always_open: "始终展开",
}

const LOCAL_SETTINGS_SEARCH: Array<{ destination: SettingsDestinationId; label: string; aliases: string[] }> = [
  { destination: "model-profiles", label: "已连接的模型服务", aliases: ["模型", "模型配置", "添加模型", "模型服务", "模型方案", "任务模型"] },
  { destination: "model-chat", label: "对话模型、API 协议与思考强度", aliases: [
    "模型连接", "默认模型", "对话模型", "主模型", "远程模型", "API key", "API 密钥", "服务地址", "Base URL", "协议", "API 协议",
    ...Object.values(nativeChatLabels), "OpenAI", "OpenAI-compatible", "OpenAI 兼容", "Chat Completions",
    "Responses", "Responses API", "OpenAI Responses API", "Responses 协议", "Gemini", "Gemini API", "Gemini 协议", "Anthropic",
    "思考强度", "普通任务思考强度", "单次输出上限", "输出上限", "输出预算", "推理预算", "上下文",
  ] },
  { destination: "model-vision", label: "看图模型", aliases: ["看图", "看图模型", "视觉模型"] },
  { destination: "model-meeting-transcribe", label: "会议转写", aliases: ["会议转写", "会议外部转写", "会议录音识别"] },
  { destination: "model-meeting-visual", label: "会议画面理解", aliases: ["会议画面", "会议截图模型"] },
  { destination: "model-meeting-minutes", label: "会议纪要模型", aliases: ["纪要模型", "会议纪要模型", "摘要模型"] },
  { destination: "model-translation", label: "翻译模型", aliases: ["翻译", "翻译模型", "快速翻译", "翻译设置", "本地翻译", "截图翻译", "截图翻译超时", "保留版式"] },
  { destination: "model-activity", label: "活动提取", aliases: ["OCR", "截图待办", "截图提取待办", "截图抽取待办"] },
  { destination: "model-local", label: "本机模型", aliases: ["本机模型", "下载模型", "本机视觉", "本地视觉定位"] },
  { destination: "input-font", label: "对话字体", aliases: ["字体", "字号", "对话字体"] },
  { destination: "input-dictation", label: "聊天听写", aliases: ["语音输入", "麦克风"] },
  { destination: "input-dictation-engine", label: "聊天听写引擎", aliases: ["听写引擎", "外部转写", "语音识别", "whisper"] },
  { destination: "input-asr-refiner", label: "听写后纠错", aliases: ["语音纠错", "听写后纠错", "asr纠错"] },
  { destination: "input-display", label: "思考过程显示", aliases: ["思考过程", "思考过程显示", "显示思考过程", "回复显示"] },
  { destination: "input-shortcuts", label: "键盘与快捷键", aliases: ["快捷键", "发送键", "按住说话"] },
  { destination: "data-files", label: "附件限制", aliases: ["附件", "文件大小", "上传限制"] },
  { destination: "data-knowledge", label: "知识使用", aliases: ["知识", "知识库", "知识范围", "知识匹配"] },
  { destination: "data-index", label: "会话索引和摘要", aliases: ["会话索引", "后台摘要"] },
  { destination: "data-archive", label: "历史保留", aliases: ["历史", "保留天数", "归档"] },
  { destination: "data-notes", label: "导出和笔记", aliases: ["导出", "笔记", "obsidian"] },
  { destination: "data-project-directory", label: "默认工作目录", aliases: ["工作目录", "默认目录", "项目目录", "沙箱", "workspace"] },
  { destination: "privacy-autonomy", label: "网页操作与应用授权", aliases: [
    "运行自主度", "全自动", "巡航", "网页巡航", "全自动巡航", "全自动+协议", "自动批准网页操作", "自动批准网页", "网页自主", "无人值守", "网页操作", "网页权限", "浏览器权限", "插件权限", "操作权限", "权限设置", "权限",
    "每次确认", "逐次确认", "启动应用", "应用启动", "启动授权", "启动权限", "撤销启动权限", "应用授权",
  ] },
  { destination: "privacy-trust", label: "站点权限与信任", aliases: ["权限", "站点权限", "信任域", "自动批准"] },
  { destination: "privacy-activity", label: "数据发送与采集", aliases: ["数据发送", "外发", "数据采集", "站点统计"] },
  { destination: "privacy-secrets", label: "密钥与环境变量", aliases: ["密钥", "环境变量", "secrets"] },
  { destination: "tools-mcp", label: "MCP 服务与授权", aliases: ["mcp", "mcp工具", "mcp服务", "mcp连接", "mcp授权", "出站mcp", "出站mcp授权"] },
  { destination: "tools-network", label: "网络扫描与授权", aliases: ["网络扫描", "netsec", "网络授权", "扫描目标"] },
  { destination: "tools-desktop", label: "桌面操作", aliases: ["桌面操作", "坐标操作", "应用面板", "应用清单", "管理应用清单"] },
  { destination: "tools-capabilities", label: "本机工具和能力档", aliases: ["shell", "能力档", "本机工具"] },
  { destination: "tools-coding", label: "编程助手", aliases: ["编程助手", "代码助手", "编程接力", "acp", "内嵌终端"] },
  { destination: "connection-pairing", label: "连接桌面端", aliases: ["配对", "配对码", "连接", "桌面端", "Companion", "配对 Companion"] },
  { destination: "connection-maintenance", label: "连接状态", aliases: ["日志", "诊断", "诊断摘要", "复制诊断摘要", "版本", "连接状态与升级", "配置版本", "配置同步"] },
]

// Only static page metadata belongs in search. Never index a user's saved values.
const term = (value: string) => value.toLowerCase().replace(/\s+/g, "")
const pages = (Object.keys(SETTINGS_DESTINATIONS) as SettingsDestinationId[]).map(destination => {
  const page = SETTINGS_DESTINATIONS[destination]
  const extra = LOCAL_SETTINGS_SEARCH.find(row => row.destination === destination)
  return {
    destination, title: page.title, category: SETTINGS_CATEGORIES[page.category].title,
    aliasLabel: extra?.label, names: [page.title, ...(extra?.aliases ?? [])].map(term),
    description: term(page.description),
  }
})

/** Exact rule actions are separate from suggestions. Always rank the exact action first. */
export function searchSettings(raw: string) {
  const query = term(raw).replace(/[。！？?!]$/, "").replace(/^(?:请)?(?:搜索|查找|打开|查看)/, "").replace(/(?:在哪里|在哪|怎么设置)$/, "")
  if (!query) return []
  return pages.flatMap(page => {
    const { names, description } = page
    const rank = names[0] === query ? 0
      : names.includes(query) ? 1
      : names.some(name => name.startsWith(query)) ? 2
      : names.some(name => name.includes(query)) ? 3
      : description.includes(query) ? 4 : -1
    return rank < 0 ? [] : [{ ...page, rank }]
  }).sort((a, b) => a.rank - b.rank)
}

export type LocalSettingsIntent =
  | { type: "search"; destination: string; label: string }
  | { type: "reasoning_display"; mode: ReasoningDisplay }
  | { type: "manual_knowledge" }

/** Exact actions use local rules. Other sentences go through validated semantic proposals. */
export function localSettingsIntent(raw: string, matches = searchSettings(raw)): LocalSettingsIntent | null {
  const command = raw.trim().toLowerCase().replace(/[。！？?!]$/, "")
  if (/^(?:请\s*)?(?:把)?思考过程(?:收起来|折叠|默认折叠)$/.test(command)) {
    return { type: "reasoning_display", mode: "always_collapsed" }
  }
  if (/^(?:请\s*)?(?:把)?思考过程(?:始终展开|一直展开)$/.test(command)) {
    return { type: "reasoning_display", mode: "always_open" }
  }
  if (/^(?:请\s*)?(?:把)?思考过程(?:仅推理时展开|恢复默认)$/.test(command)) {
    return { type: "reasoning_display", mode: "auto_live" }
  }
  if (/^(?:请\s*)?(?:这次对话|当前对话|这个对话)(?:(?:别|不要|不再)自动(?:带入?|加上?)(?:不相关的)?知识|只用(?:已)?勾选(?:的)?知识)$/.test(command)) {
    return { type: "manual_knowledge" }
  }
  const match = matches[0]
  if (!match || match.rank > 1) return null
  return { type: "search", destination: match.destination, label: match.rank === 0 ? match.title : match.aliasLabel ?? match.title }
}

function norm(s: string): string {
  return (s || "")
    .trim()
    .toLowerCase()
    .replace(/\s+/g, "")
    .replace(/[。.!！?？,，]/g, "")
}

/**
 * Parse a short command into a settings intent.
 * Returns `unknown` when no rule matches (caller may show help).
 */
export function parseSettingsIntent(raw: string): SettingsIntent {
  const t = norm(raw)
  if (!t) return { type: "unknown", reason: "empty" }

  if (/^(?:(?:请)?(?:打开|查看)?会议(?:工作台|纪要|记录)?|openmeeting|meetingworkbench|meeting)$/.test(t)) {
    return { type: "open_meeting" }
  }
  const packs = /^(?:请?(?:打开|查看|装配)?(场景(?:[和与]专家)?|专家)(?:面板)?|open(packs|scenes|experts))$/.exec(t)
  if (packs) {
    const target = packs[1] ?? packs[2]
    if (target === "场景" || target === "scenes") return { type: "open_packs", packSegment: "scene" }
    if (target === "专家" || target === "experts") return { type: "open_packs", packSegment: "expert" }
    return { type: "open_packs" }
  }

  if (
    /开启连续听写|打开连续听写|启用连续听写|连续听写开|开启听写\+|打开听写\+|enablecontinuous|continuouson/.test(
      t,
    )
  ) {
    return { type: "set_dictation_mode", mode: "continuous" }
  }
  if (
    /关闭连续听写|经典短听|短听写|classic听写|disablecontinuous|continuousoff|经典模式/.test(t)
  ) {
    return { type: "set_dictation_mode", mode: "classic" }
  }

  if (
    /开启实时|打开实时|实时出字|字级流式|实时字级|enablerealtime|liveinterim|streamingon/.test(t)
  ) {
    return { type: "set_realtime_streaming", enabled: true }
  }
  if (/关闭实时|关掉实时|disablerealtime|streamingoff/.test(t)) {
    return { type: "set_realtime_streaming", enabled: false }
  }

  if (
    /开启按住|打开按住|启用热键|开启热键|按住说话|holdon|enablehotkey|hotkeyon/.test(t)
  ) {
    return { type: "set_hotkey_enabled", enabled: true }
  }
  if (/关闭按住|关闭热键|关掉热键|holdoff|disablehotkey|hotkeyoff/.test(t)) {
    return { type: "set_hotkey_enabled", enabled: false }
  }
  if (/默认热键|恢复热键|resethotkey/.test(t)) {
    return { type: "enable_hotkey_default" }
  }

  if (/开启纠错|打开纠错|开启asr|启用asr|refineron|enableasr/.test(t)) {
    return { type: "set_asr_refiner", enabled: true }
  }
  if (/关闭纠错|关掉纠错|关闭asr|refineroff|disableasr/.test(t)) {
    return { type: "set_asr_refiner", enabled: false }
  }

  if (/浏览器听写|浏览器识别|云听写|browserstt|usebrowser/.test(t)) {
    return { type: "set_stt_engine", engine: "browser" }
  }
  if (/本机听写|本机识别|本地whisper|localstt|uselocal|本地听写/.test(t)) {
    return { type: "set_stt_engine", engine: "local" }
  }

  return { type: "unknown", reason: "no_match" }
}
