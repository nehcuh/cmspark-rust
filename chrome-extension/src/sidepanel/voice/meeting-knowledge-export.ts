export type KnowledgeExportMaterial = {
  transcript_chars: number
  minutes_chars: number
  visual_frames: number
  enters_knowledge: true
  knowledge_use: string
}

export type PreparedKnowledgeExport = {
  consent_token: string
  material: KnowledgeExportMaterial
}

export type ExportedKnowledge = {
  doc_id: string
  doc_name: string
  doc_version: string
  exported_at: string
  updated?: boolean
}

const KNOWLEDGE_EXPORT_ERRORS: Record<string, string> = {
  minutes_consent_required: "请确认后再沉淀到知识库",
  minutes_consent_changed: "会议材料已变化，请重新核对并确认",
  knowledge_export_busy: "该会议正在沉淀到知识库，请等待当前结果",
  empty_transcript: "没有可沉淀的转写",
  minutes_required: "请先生成会议纪要",
  not_found: "未找到这场会议",
  origin_denied: "当前连接不能沉淀会议",
  knowledge_unavailable: "知识库尚未就绪",
  knowledge_export_failed: "沉淀到知识库失败，会议原文仍保留",
  visual_evidence_corrupt: "画面证据文件损坏",
  visual_evidence_unavailable: "暂时无法读取画面证据",
  invalid_message: "会议沉淀请求无效",
}

export function meetingKnowledgeExportDisabled(input: {
  minutes: boolean
  transcript: boolean
  busy?: boolean
  connected?: boolean
}): boolean {
  return !input.minutes || !input.transcript || input.busy === true || input.connected === false
}

export function knowledgeExportConfirmLines(material: KnowledgeExportMaterial): string[] {
  return [
    `转写 ${material.transcript_chars} 字`,
    `纪要 ${material.minutes_chars} 字`,
    `画面 ${material.visual_frames} 帧`,
    material.knowledge_use,
  ]
}

export function knowledgeExportErrorText(code: string, message = ""): string {
  const known = KNOWLEDGE_EXPORT_ERRORS[code]
  const base = known || message || "沉淀到知识库失败"
  if (!code) return base
  return base.includes(code) ? base : `${base}（${code}）`
}

export function knowledgeExportSuccessText(docName: string): string {
  return `已沉淀到知识库：${docName}`
}

function count(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0
}

export function readPreparedKnowledgeExport(message: any): PreparedKnowledgeExport {
  const material = message?.material
  if (typeof message?.consent_token !== "string" || message.consent_token.length !== 36) {
    throw new Error("无法核对知识库沉淀确认。")
  }
  if (!count(material?.transcript_chars) || !count(material?.minutes_chars) || !count(material?.visual_frames) || material.visual_frames > 240) {
    throw new Error("无法核对知识库沉淀范围。")
  }
  const knowledgeUse = typeof material.knowledge_use === "string" ? material.knowledge_use.trim() : ""
  if (!knowledgeUse || material.enters_knowledge !== true) throw new Error("无法核对知识库沉淀范围。")
  return {
    consent_token: message.consent_token,
    material: {
      transcript_chars: material.transcript_chars,
      minutes_chars: material.minutes_chars,
      visual_frames: material.visual_frames,
      enters_knowledge: true,
      knowledge_use: knowledgeUse,
    },
  }
}

export function readExportedKnowledge(message: any): ExportedKnowledge {
  if (typeof message?.doc_id !== "string" || !message.doc_id || typeof message?.doc_name !== "string" || !message.doc_name.trim()) {
    throw new Error("知识库回执缺少文档名")
  }
  return {
    doc_id: message.doc_id,
    doc_name: message.doc_name,
    doc_version: typeof message.doc_version === "string" ? message.doc_version : "",
    exported_at: typeof message.exported_at === "string" ? message.exported_at : "",
    updated: message.updated === true,
  }
}
