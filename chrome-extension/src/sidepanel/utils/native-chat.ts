/** Desktop's active chat route. Never copy this snapshot into an editable LLM draft. */
export const nativeChatLabels = {
  local: "本机服务",
  openai: "OpenAI Chat Completions",
  responses: "OpenAI Responses",
  anthropic: "Anthropic Messages",
  gemini: "Google Gemini",
} as const

export type NativeChatProtocol = keyof typeof nativeChatLabels
export type NativeChatState = Readonly<{
  protocol: NativeChatProtocol
  model_name: string
  ready: boolean
  authorized: boolean
  browser_interaction?: true
}>

export function isNativeChatProtocol(value: unknown): value is NativeChatProtocol {
  return typeof value === "string" && Object.hasOwn(nativeChatLabels, value)
}

export function readNativeChat(snapshot: unknown): NativeChatState | undefined {
  if (!snapshot || typeof snapshot !== "object") return
  const { protocol, model_name, ready, authorized } = snapshot as Partial<NativeChatState>
  if (!isNativeChatProtocol(protocol) || typeof model_name !== "string" ||
      model_name.length > 512 || model_name !== model_name.trim() || /[\u0000-\u001f\u007f-\u009f]/u.test(model_name) ||
      typeof ready !== "boolean" || typeof authorized !== "boolean" ||
      (ready && !model_name) || (authorized && !ready)) return
  const interaction = protocol !== "local" && authorized &&
    (snapshot as Partial<NativeChatState>).browser_interaction === true
  return { protocol, model_name, ready, authorized, ...(interaction ? {browser_interaction:true as const} : {}) }
}

export function nativeChatStatus(chat: NativeChatState): string {
  return !chat.ready ? "待配置" : chat.authorized ? "可用" : "待授权"
}

export function nativeChatSummary(chat: NativeChatState): string {
  return [chat.model_name, nativeChatLabels[chat.protocol], nativeChatStatus(chat)].filter(Boolean).join(" · ")
}

export function isNativeChatTestId(value: unknown): value is string {
  return typeof value === "string" && /^native-chat-test-[a-zA-Z0-9-]{1,48}$/.test(value)
}
