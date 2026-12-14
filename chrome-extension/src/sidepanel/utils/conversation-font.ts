import {
  CONVERSATION_FONT_METRICS,
  type ConversationFontSize,
} from "../../shared/conversation-font"

export {
  CONVERSATION_FONT_METRICS,
  CONVERSATION_FONT_SIZES,
  DEFAULT_CONVERSATION_FONT_SIZE,
  conversationFontSizeFromConfig,
  isConversationFontSize,
  normalizeConversationFontSize,
  type ConversationFontSize,
} from "../../shared/conversation-font"

/** CSS variables are consumed only by message/code/composer selectors, never settings or navigation. */
export function conversationFontStyle(size: ConversationFontSize): Record<string, string> {
  const metrics = CONVERSATION_FONT_METRICS[size]
  return {
    "--cm-conversation-font-size": `${metrics.message}px`,
    "--cm-conversation-code-font-size": `${metrics.code}px`,
  }
}
