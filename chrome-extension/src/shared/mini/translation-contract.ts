// Generated from companion/src/mini/translation-contract.ts by companion/scripts/generate-client-contracts.mjs.
export const TRANSLATION_TARGETS = ['简体中文', '繁體中文', 'English', '日本語', '한국어', 'Français', 'Deutsch', 'Español'] as const
export const TRANSLATION_SOURCES = ['auto', '中文', 'English', '日本語', '한국어', 'Français', 'Deutsch', 'Español'] as const
export type TranslationSource = typeof TRANSLATION_SOURCES[number]
export type TranslationLanguage = typeof TRANSLATION_TARGETS[number]
export type TranslationMode = 'text' | 'layout'
export type TranslationBlock = { type: 'paragraph' | 'footnote' | 'code'; text: string }
  | { type: 'heading'; level: number; text: string }
  | { type: 'list'; ordered: boolean; items: string[] }
  | { type: 'table'; headers?: string[]; rows: string[][] }
export type TranslationResult = {
  status: 'translated' | 'mixed' | 'no_match' | 'unreadable'
  detected: string
  source_blocks: TranslationBlock[]
  blocks: TranslationBlock[]
  warnings: string[]
}

export function validMiniTranslationRequest(m: Record<string, unknown>): boolean {
  const validId = (id: unknown) => typeof id === 'string' && /^[a-zA-Z0-9_-]{1,100}$/.test(id)
  if (!validId(m.id) || !validId(m.document_id)) return false
  const keys = ['type', 'id', 'document_id', 'op']
  const only = (...fields: string[]) => Object.keys(m).every(key => keys.includes(key) || fields.includes(key))
  if (m.op === 'translation_cancel') return validId(m.request_id) && only('request_id')
  if (m.mode !== 'text' && m.mode !== 'layout') return false
  if (m.op === 'translation_target') return only('mode')
  if (m.op !== 'translation_run' || !TRANSLATION_SOURCES.includes(m.source_language as TranslationSource)
    || !TRANSLATION_TARGETS.includes(m.language as TranslationLanguage)
    || typeof m.expected_target !== 'string' || !m.expected_target.length || m.expected_target.length > 200) return false
  const material = m.mode === 'text' ? 'text' : 'image_base64'
  const value = m[material]
  return only('mode', 'source_language', 'language', 'expected_target', material)
    && typeof value === 'string' && value.length > 0
    && (m.mode === 'text' ? value.length <= 16000 && !!value.trim() : value.length <= 8 * 1024 * 1024)
}
