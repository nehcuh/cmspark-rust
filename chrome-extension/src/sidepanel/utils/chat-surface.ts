import { nativeChatStatus, nativeChatSummary, type NativeChatState } from "./native-chat"

type SurfaceState = {
  connectionState: string
  configEpochInvalid?: boolean
  configHydratedFromCompanion?: boolean
  config: { native_approval_policy?: string }
  nativeChat?: NativeChatState
}

// Only a profile ID can override a Rust thread. Never label such a conversation
// as a remote connection, or use the loopback task default as the active model.
export function chatSurface(state: SurfaceState, override?: object) {
  if (state.connectionState !== "connected") return { mode: "offline", label: "连接桌面端" } as const
  if (!state.configHydratedFromCompanion || state.configEpochInvalid) return { mode: "unknown", label: "对话模型" } as const
  if (!state.config.native_approval_policy) return { mode: "legacy" } as const
  if (override && "profile_id" in override && typeof override.profile_id === "string" && override.profile_id) {
    return { mode: "profile", label: "本机模型方案", detail: "本对话已单独绑定本机方案，查看模型配置" } as const
  }
  const chat = state.nativeChat
  if (!chat) return { mode: "unknown", label: "对话模型" } as const
  return {
    mode: !chat.ready ? "setup" : !chat.authorized ? "grant" : chat.protocol === "local" ? "local" : "remote",
    label: chat.model_name || "选择模型",
    detail: nativeChatSummary(chat),
    attention: !chat.authorized ? nativeChatStatus(chat) : undefined,
  } as const
}

export type ChatSurfaceMode = ReturnType<typeof chatSurface>["mode"]
