/** Chrome's default device is independent of the operating system default. */
export const MICROPHONE_DEVICE_KEY = "voiceMicrophoneDeviceId"
export const SYSTEM_MICROPHONE_ID = "default"

export function microphoneSelection(value: unknown, platform = globalThis.navigator?.platform): string {
  if (typeof value === "string") return value // A saved empty value explicitly follows Chrome.
  return platform?.startsWith("Mac") ? SYSTEM_MICROPHONE_ID : ""
}

export async function microphoneConstraints(): Promise<MediaTrackConstraints> {
  const stored = typeof chrome !== "undefined" && chrome.storage?.local
    ? await chrome.storage.local.get(MICROPHONE_DEVICE_KEY)
    : {}
  const id = microphoneSelection(stored?.[MICROPHONE_DEVICE_KEY])
  return {
    channelCount: 1,
    echoCancellation: true,
    noiseSuppression: true,
    ...(id ? { deviceId: { exact: id } } : {}),
  }
}

export async function openMicrophone(): Promise<MediaStream> {
  return navigator.mediaDevices.getUserMedia({ audio: await microphoneConstraints() })
}

/** One getUserMedia failure. This does not open another device or change the saved id. */
export type MicrophoneOpenFailure =
  | "microphone-missing"
  | "microphone-busy"
  | "not-allowed"
  | "aborted"
  | "audio-capture"

/**
 * Distinguish a saved device that is gone from a device that is busy or not authorized.
 * Chrome reports a missing exact deviceId as OverconstrainedError, often with an empty message.
 * A plain Error whose message text is that name is not a device result.
 */
export function classifyMicrophoneOpenError(error: unknown): MicrophoneOpenFailure {
  if (!error || typeof error !== "object") return "audio-capture"
  const record = error as { name?: unknown; code?: unknown }
  if (record.code === "aborted") return "aborted"
  const name = typeof record.name === "string" ? record.name : ""
  if (name === "OverconstrainedError" || name === "NotFoundError") return "microphone-missing"
  if (name === "NotReadableError" || name === "TrackStartError") return "microphone-busy"
  if (name === "NotAllowedError" || name === "PermissionDeniedError") return "not-allowed"
  return "audio-capture"
}

export function stopMicrophoneTracks(stream: MediaStream | null): void {
  for (const track of stream?.getTracks() ?? []) {
    try {
      track.stop()
    } catch {
      // Continue releasing the other tracks.
    }
  }
}
