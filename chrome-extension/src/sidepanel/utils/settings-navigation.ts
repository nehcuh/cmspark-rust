import type { SettingsSectionId } from "./settings-sections"

export const SETTINGS_CATEGORIES = {
  models: { title: "模型与服务", description: "模型连接、截图、翻译与会议" },
  input: { title: "输入与交互", description: "字号、快捷键、听写与思考显示" },
  data: { title: "数据与知识", description: "附件、知识库、归档与导出" },
  privacy: { title: "隐私与权限", description: "网页操作、启动应用与数据采集" },
  tools: { title: "工具与集成", description: "本机工具、网络、MCP 与编程" },
  connection: { title: "连接与维护", description: "桌面端配对与连接状态" },
} as const

export type SettingsCategoryId = keyof typeof SETTINGS_CATEGORIES

export const SETTINGS_DESTINATIONS = {
  "model-chat": { category: "models", section: "model", title: "对话模型", description: "模型连接与思考强度" },
  "model-vision": { category: "models", section: "model", title: "看图与截图", description: "截图分析、独立视觉服务与降级策略" },
  "model-meeting-transcribe": { category: "models", section: "model", title: "会议转写", description: "为会议录音和导入音频选择转写服务" },
  "model-meeting-visual": { category: "models", section: "model", title: "会议画面理解", description: "选择识别会议截图的模型服务" },
  "model-meeting-minutes": { category: "models", section: "model", title: "会议纪要", description: "继承对话模型或指定文本模型" },
  "model-translation": { category: "models", section: "model", title: "翻译", description: "翻译模型、保留版式与截图翻译超时" },
  "model-activity": { category: "models", section: "model", title: "活动提取", description: "活动记录中的文字识别与截图提取待办" },
  "model-local": { category: "models", section: "experimental", title: "本机模型", description: "本机视觉定位模型的支持状态" },
  "model-background": { category: "models", section: "model", title: "后台任务", description: "对话压缩、会话要点与标签提取" },
  "model-profiles": { category: "models", section: "model", title: "文本模型配置", description: "保存、命名并复用文本模型连接" },
  "input-font": { category: "input", section: "voice", title: "对话字体", description: "只调整消息、代码和输入框的字号" },
  "input-shortcuts": { category: "input", section: "voice", title: "发送与听写快捷键", description: "发送键及按住说话的组合键" },
  "input-dictation": { category: "input", section: "voice", title: "聊天听写", description: "麦克风、实时出字与听写方式" },
  "input-dictation-engine": { category: "input", section: "voice", title: "听写引擎", description: "浏览器、系统、本机模型与外部服务" },
  "input-asr-refiner": { category: "input", section: "voice", title: "听写纠错", description: "用当前对话模型校正转写文本" },
  "input-display": { category: "input", section: "voice", title: "思考过程展示", description: "在聊天界面中何时展开思考过程" },
  "data-knowledge": { category: "data", section: "export", title: "知识使用", description: "当前对话的知识范围与选用方式" },
  "data-files": { category: "data", section: "export", title: "文件上传", description: "附件大小、文本容量与图片分析" },
  "data-index": { category: "data", section: "export", title: "会话索引", description: "自动提取标签与要点，以及运行上限" },
  "data-archive": { category: "data", section: "export", title: "对话归档", description: "控制会话中保存的工具操作记录" },
  "data-notes": { category: "data", section: "export", title: "笔记导出", description: "Markdown 导出、思考过程与笔记库" },
  "data-project-directory": { category: "data", section: "export", title: "默认工作目录", description: "选择工作目录并查看迁移进度" },
  "privacy-autonomy": { category: "privacy", section: "security", title: "网页操作与应用授权", description: "管理网页巡航、操作确认和启动应用的权限" },
  "privacy-trust": { category: "privacy", section: "security", title: "信任规则与审计", description: "会话授权、自动批准、协议解锁与日志" },
  "privacy-activity": { category: "privacy", section: "security", title: "活动与站点统计", description: "活动采集范围、站点统计与保留规则" },
  "privacy-secrets": { category: "privacy", section: "secrets", title: "密钥与环境", description: "管理工具使用的密钥和环境变量" },
  "tools-capabilities": { category: "tools", section: "integrations", title: "本机能力", description: "本机工具开关与工作区限制" },
  "tools-network": { category: "tools", section: "integrations", title: "网络授权", description: "网络与扫描工具的适用范围" },
  "tools-mcp": { category: "tools", section: "integrations", title: "MCP 服务与授权", description: "查看可用的 MCP 连接与授权范围" },
  "tools-desktop": { category: "tools", section: "integrations", title: "桌面操作", description: "查看系统支持的操作与应用清单" },
  "tools-coding": { category: "tools", section: "integrations", title: "编程接力", description: "编程助手、终端及并发设置" },
  "connection-pairing": { category: "connection", section: "connection", title: "连接桌面端", description: "粘贴配对码以连接或切换桌面端" },
  "connection-maintenance": { category: "connection", section: "connection", title: "连接状态", description: "核对配对与配置同步，复制诊断摘要" },
} as const satisfies Record<string, { category: SettingsCategoryId; section: SettingsSectionId; title: string; description: string }>

export type SettingsDestinationId = keyof typeof SETTINGS_DESTINATIONS

const legacyDestinations = {
  connection: "connection-pairing",
  model: "model-chat",
  voice: "input-dictation",
  secrets: "privacy-secrets",
  security: "privacy-autonomy",
  integrations: "tools-capabilities",
  export: "data-files",
  experimental: "model-local",
} as const satisfies Record<SettingsSectionId, SettingsDestinationId>

export function resolveSettingsDestination(id: string): SettingsDestinationId | undefined {
  if (Object.hasOwn(SETTINGS_DESTINATIONS, id)) return id as SettingsDestinationId
  return Object.hasOwn(legacyDestinations, id) ? legacyDestinations[id as SettingsSectionId] : undefined
}

export function modelEndpointLabel(value: string | undefined): string | undefined {
  if (!value) return undefined
  try {
    const endpoint = new URL(value)
    return endpoint.protocol === "http:" || endpoint.protocol === "https:" ? endpoint.host : undefined
  } catch {
    return undefined
  }
}
