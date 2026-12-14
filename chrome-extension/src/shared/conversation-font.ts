// Generated from companion/src/conversation-font.ts by companion/scripts/generate-client-contracts.mjs.
export const CONVERSATION_FONT_SIZES = ["small", "standard", "large"] as const
export type ConversationFontSize = typeof CONVERSATION_FONT_SIZES[number]
export const DEFAULT_CONVERSATION_FONT_SIZE: ConversationFontSize = "standard"

export const CONVERSATION_FONT_METRICS: Readonly<Record<ConversationFontSize, Readonly<{ message: number; code: number }>>> = {
  small: { message: 13, code: 12 },
  standard: { message: 15, code: 13 },
  large: { message: 17, code: 15 },
}

export function isConversationFontSize(value: unknown): value is ConversationFontSize {
  return value === "small" || value === "standard" || value === "large"
}

/** Missing and hand-edited legacy values are display-safe standard, never a new persisted preference. */
export function normalizeConversationFontSize(value: unknown): ConversationFontSize {
  return isConversationFontSize(value) ? value : DEFAULT_CONVERSATION_FONT_SIZE
}

export function conversationFontSizeFromConfig(config: unknown): ConversationFontSize {
  if (!config || typeof config !== "object" || Array.isArray(config)) return DEFAULT_CONVERSATION_FONT_SIZE
  const summoner = (config as { summoner?: unknown }).summoner
  if (!summoner || typeof summoner !== "object" || Array.isArray(summoner)) return DEFAULT_CONVERSATION_FONT_SIZE
  return normalizeConversationFontSize((summoner as { conversation_font_size?: unknown }).conversation_font_size)
}

export type SummonerConversationSettings = {
  send_shortcut: "Enter" | "Cmd+Enter" | "Ctrl+Enter"
  conversation_font_size: ConversationFontSize
}

/** The only Quick Chat settings projection: no credentials, full config, or revision write capability. */
export function projectSummonerConversationSettings(config: unknown): SummonerConversationSettings {
  const summoner = config && typeof config === "object" && !Array.isArray(config)
    ? (config as { summoner?: unknown }).summoner
    : undefined
  const value = summoner && typeof summoner === "object" && !Array.isArray(summoner)
    ? (summoner as { send_shortcut?: unknown }).send_shortcut
    : undefined
  return {
    send_shortcut: value === "Cmd+Enter" || value === "Ctrl+Enter" || value === "Enter" ? value : "Enter",
    conversation_font_size: conversationFontSizeFromConfig(config),
  }
}
