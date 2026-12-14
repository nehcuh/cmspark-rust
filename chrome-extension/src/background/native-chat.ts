import { isNativeChatProtocol, isNativeChatTestId } from "../sidepanel/utils/native-chat"
import { workspaceSenderAllowed } from "./workspace-sender"

/** No credentials, endpoint, model override or grant can cross this boundary. */
export function forwardNativeChat(
  message: Record<string, unknown>,
  sender: chrome.runtime.MessageSender | undefined,
  extensionId: string,
  client?: { isNativeDesktop(): boolean; send(frame: object): boolean },
): { ok: boolean } {
  if (!workspaceSenderAllowed(sender, extensionId) || !client?.isNativeDesktop() || message.user_gesture !== true) {
    return { ok: false }
  }
  const { id, type, protocol } = message
  if (type === "native.chat.configure" && typeof id === "string" && /^native-chat-open-[a-zA-Z0-9-]{1,48}$/.test(id) &&
      isNativeChatProtocol(protocol) && Object.keys(message).length === 4) {
    return { ok: client.send({ type, id, protocol, user_gesture: true }) }
  }
  if (type === "config.test" && isNativeChatTestId(id) && Object.keys(message).length === 3) {
    return { ok: client.send({ type, id }) }
  }
  return { ok: false }
}
